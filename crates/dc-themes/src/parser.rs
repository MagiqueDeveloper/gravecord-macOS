//! Pure-Rust CSS stylesheet parser & evaluator built on `cssparser 0.37`.
//! Extracts `@import` links, `@font-face` rules, custom properties (`--*`) across `:root` / `body` /
//! `.theme-*` / `@media` / `@container style(...)`, fonts, backgrounds, gradients, and diagnostics.

use crate::{MAX_EXPANDED, MAX_NESTING};
use crate::aliases::expand_aliases;
use crate::color::{eval_numeric, parse_color, split_top_level, split_ws_top_level};
use crate::loader::{ThemeLoader, derive_loader, parse_keyframes};
use crate::layout::{
    ChatCard, IconBox, IconPart, IconTints, LABEL_PROPS, LOADER_PROPS, MessageCard, PANEL_PROPS, Panel,
    PanelLabel, PanelLabelSlot, PanelLabels, RowState, ThemeFrame, ThemeLayout, ThemeRadii, ThemeSurfaces,
    UserDock, derive_chat_card, derive_frame, derive_icon_tints, derive_layout, derive_message_card,
    derive_radii, derive_surfaces, derive_user_dock, discord_length_default, eval_length,
    expand_box_shorthand, guilds_overlay_top_bar, guilds_rotated_horizontal, icon_box_of_class,
    members_over_wallpaper, panel_of_class, parse_css_content, parse_font_weight,
};
use crate::old_names;
use cssparser::{Parser, ParserInput, Token};
use dc_tokens::Theme;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

fn default_true() -> bool {
    true
}

/// A single parsed `@font-face` entry (e.g. from Google Fonts CSS or inline `@font-face`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FontFaceSpec {
    pub family: String,
    pub url: String,
    pub weight: u16,
    pub italic: bool,
    /// True when no `unicode-range` is declared or when it covers Basic Latin (`U+0020..=U+007E`).
    #[serde(default = "default_true")]
    pub covers_basic_latin: bool,
}

/// A parsed `linear-gradient(...)` stop `(packed_0xRRGGBBAA, position_0_to_1)`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GradientSpec {
    pub angle_deg: f32,
    pub stops: Vec<(u32, f32)>,
}

/// Extracted window background (ClearVision / FrostedGlass / Translucence / gradient themes).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ThemeBackground {
    /// Remote or `file://` image URL from `--background-image` or `body`/`#app-mount` `background-image`.
    pub image_url: Option<String>,
    /// Linear gradient fallback / backdrop from `background-image: linear-gradient(...)`.
    pub gradient: Option<GradientSpec>,
    /// Optional blur radius in logical pixels (`--background-blur`).
    pub blur_px: f32,
    /// Optional tint/shading overlay color (`0xRRGGBBAA`, e.g. `--background-shading` or `--backdrop-overlay`).
    pub shading: Option<u32>,
    /// Optional overall wallpaper opacity (`0.0..=1.0`, default `1.0`).
    pub opacity: f32,
    /// The opaque colour (`0xRRGGBBAA`) a theme's own rule gives the window's topmost background box (`.bg_Fd0FEH`,
    /// or one under it when it is cleared); `None` while official's fill shows there.
    #[serde(default)]
    pub fill: Option<u32>,
}

impl ThemeBackground {
    pub fn is_active(&self) -> bool {
        self.image_url.is_some() || self.gradient.is_some()
    }
}

/// Transparent compatibility summary shown in Settings -> Themes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThemeDiagnostics {
    pub total_rules: usize,
    pub matched_rules: usize,
    pub unsupported_rules: usize,
    pub resolved_tokens: usize,
    pub custom_vars_count: usize,
    pub font_faces_count: usize,
    pub import_urls: Vec<String>,
    /// Sample of selector/rule patterns that target Chromium DOM layout rather than tokens.
    pub unsupported_samples: Vec<String>,
}

/// Home tile paint is separate from the full-window wallpaper.
#[derive(Clone, Debug, PartialEq)]
pub enum HomeFill {
    Solid(u32),
    Gradient(GradientSpec),
    Image { url: String, contain: bool },
}

fn home_fill(vars: &HashMap<String, String>) -> Option<HomeFill> {
    let get = |name: &str| vars.get(name).map_or("", |v| v.trim());
    match get("--custom-dms-background") {
        "color" => {
            let paint = get("--dms-background-color");
            if let Some(color) = parse_color(paint) {
                return Some(HomeFill::Solid(color));
            }
            crate::color::strip_func(paint, "linear-gradient")?;
            parse_linear_gradient(paint).map(HomeFill::Gradient)
        }
        "image" => {
            let paint = get("--dms-background-image-url");
            crate::color::strip_func(paint, "url")?;
            let url = extract_css_url(paint)?;
            Some(HomeFill::Image {
                url,
                contain: get("--dms-background-image-size") == "contain",
            })
        }
        _ => None,
    }
}

/// The surfaces, frame and icon colours of a theme that hold while a colour theme draws the window
/// (`layout::holds_under_colour_theme`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct UnderColourTheme {
    pub surfaces: ThemeSurfaces,
    pub frame: ThemeFrame,
    pub icons: IconTints,
}

/// Fully compiled theme state ready for `ui::color`, font loader, and backdrop rendering.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ResolvedTheme {
    /// Overridden Discord design tokens (`--token-name` -> packed `0xRRGGBBAA`).
    pub tokens: HashMap<String, u32>,
    /// All resolved raw custom property strings (`--*` -> expanded value).
    pub vars: HashMap<String, String>,
    /// Optional UI font family (`--font-primary` / `--font` / `body { font-family }`).
    pub ui_font: Option<String>,
    /// Optional base UI font weight (`body { font-weight }`, e.g. `300`).
    pub ui_font_weight: Option<u16>,
    /// The space the theme adds after each character (`body { letter-spacing }`).
    pub ui_letter_spacing: Option<LetterSpacing>,
    /// Optional monospace font family (`--font-code` / `--code-font`).
    pub code_font: Option<String>,
    /// Parsed `@font-face` declarations discovered in the stylesheet(s).
    pub font_faces: Vec<FontFaceSpec>,
    /// Window wallpaper / gradient / blur / shading configuration.
    pub background: ThemeBackground,
    /// Floating-panel geometry, when the theme spaces the main window's panels apart.
    pub layout: Option<ThemeLayout>,
    /// The title bar's height from `--custom-app-top-bar-height` (module 300559 sizes the bar and its window buttons
    /// with it), when the theme sets it.
    pub top_bar_height: Option<f32>,
    /// The height of the page headers from `--custom-channel-header-height`, when the theme sets it.
    pub channel_header_height: Option<f32>,
    /// The member list's width from `--custom-member-list-width`, when the theme sets it.
    pub member_list_width: Option<f32>,
    /// The space round the settings window from `--custom-viewport-padding`, when the theme sets it on the app.
    pub viewport_padding: Option<f32>,
    /// Overridden corner radii from `--radius-*` variables, universal `border-radius`, and avatar/rail masks.
    pub radii: ThemeRadii,
    /// Small border labels extracted from `::before` / `::after { content: "..." }` on known panels.
    pub panel_labels: PanelLabels,
    /// Component-level surface and text colour overrides (settings sidebar/search/nav, DM list items).
    pub surfaces: ThemeSurfaces,
    /// Fill, corner and border of the server list, channel list and account panel from their class rules.
    pub frame: ThemeFrame,
    /// What is left of `surfaces`, `frame` and `icons` while a colour theme is on.
    pub colour_theme: UnderColourTheme,
    /// The title a theme writes over the member list's column in the chat header.
    pub members_title: Option<String>,
    /// The card a theme draws a message's text on, from its `.messageContent_2i8Bfm` rule.
    pub message_card: Option<MessageCard>,
    /// An inset rounded chat panel painted behind messages (`chatContent_*::before`).
    pub chat_card: Option<ChatCard>,
    /// Floating user-controls dock (`panels_*` transparent/borderless with pill `.buttons_*`).
    pub user_dock: Option<UserDock>,
    /// Whether `.guilds_*` is rotated into a horizontal top bar (`transform: rotate(-90deg)`).
    pub horizontal_guilds: bool,
    /// Icon colours from `svg` and `path` rules inside the boxes of [`IconBox`].
    pub icons: IconTints,
    /// What the theme makes of the loading screen.
    pub loader: Option<ThemeLoader>,
    /// A theme can style the direct messages tile independently of the window.
    pub home_fill: Option<HomeFill>,
    /// The other pictures the theme gives Discord's emoji.
    pub emoji: std::sync::Arc<crate::EmojiRules>,
    /// Diagnostic counts & warnings for the user.
    pub diagnostics: ThemeDiagnostics,
}

/// A `letter-spacing`: a length, or a share of the advance of the `0` of the font it is declared in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LetterSpacing {
    Px(f32),
    Ch(f32),
}

/// `body { letter-spacing }`. `em` and `rem` are the body's 16px: no official rule gives the body a size.
fn parse_letter_spacing(raw: &str) -> Option<LetterSpacing> {
    let value = raw.trim().to_ascii_lowercase();
    let number = |unit: &str| {
        value
            .strip_suffix(unit)
            .and_then(|number| number.trim().parse::<f32>().ok())
            .filter(|number| number.is_finite())
    };
    let spacing = if let Some(ch) = number("ch") {
        LetterSpacing::Ch(ch.clamp(-1., 4.))
    } else {
        let px = number("rem").or_else(|| number("em")).map(|em| em * 16.).or_else(|| eval_length(&value))?;
        LetterSpacing::Px(px.clamp(-16., 64.))
    };
    (!matches!(spacing, LetterSpacing::Px(0.) | LetterSpacing::Ch(0.))).then_some(spacing)
}

/// A property declared on the body or the app overrides an inherited
/// value before specificity or importance are compared on that element.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum VariableScope {
    Root,
    Body,
    App,
    Universal,
}

#[derive(Clone, Debug)]
struct RawDecl {
    scope: VariableScope,
    name: String,
    value: String,
    important: bool,
    specificity: u16,
    order: usize,
}

/// A `border-radius` declared under a universal selector (`*` or `*:not(...)`).
#[derive(Clone, Debug)]
struct UniversalRadiusDecl {
    decl: RawDecl,
    excludes_avatars: bool,
}

/// The boxes under the main window's panels, each inside the one before it (module 596339); `.bg_Fd0FEH` and
/// `.layers_QbT-Jy` lie beside each other in `.app_QbT-Jy`. `body` (with `html`), `#app-mount` (`.appMount_gEkNtR`),
/// `.app_QbT-Jy` and `.bg_Fd0FEH` each fill the window with `--background-base-lowest` or the app frame without a
/// theme; the others have no fill of their own there.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum BgLayer {
    Body,
    AppMount,
    /// `.app_YRXZu0`.
    AppWrap,
    /// `.app_QbT-Jy`.
    App,
    Bg,
    /// `.layers_QbT-Jy.layers_Fd0FEH`: holds the main window's layer and the ones over it (User Settings).
    Layers,
    /// `.layer_Fd0FEH.baseLayer_Fd0FEH`: the main window's.
    BaseLayer,
}

impl BgLayer {
    const ALL: [Self; 7] =
        [Self::Body, Self::AppMount, Self::AppWrap, Self::App, Self::Bg, Self::Layers, Self::BaseLayer];

    fn bit(self) -> u8 {
        1 << self as u8
    }

    /// Whether official fills the box without a theme.
    fn filled_by_default(self) -> bool {
        matches!(self, Self::Body | Self::AppMount | Self::App | Self::Bg)
    }
}

/// A box of the window, or one of the two boxes only a theme makes in it. Those count where they cover the window
/// under the panels (`BoxStyles::covers`, `paint_order`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum BoxPart {
    Itself,
    Before,
    After,
}

type BgBox = (BgLayer, BoxPart);

/// One of the `BOX_PROPS` declared on one of the boxes under the panels.
#[derive(Clone, Debug)]
struct BgDecl {
    of: BgBox,
    decl: RawDecl,
}

/// A box property declared on one of the main window's panels (`layout::Panel`).
#[derive(Clone, Debug)]
struct PanelDecl {
    panel: Panel,
    decl: RawDecl,
}

/// A property declared on a panel's `::before` / `::after` pseudo-element.
#[derive(Clone, Debug)]
struct LabelDecl {
    slot: PanelLabelSlot,
    hover: bool,
    decl: RawDecl,
}

#[derive(Clone, Debug)]
struct ContainerBlock {
    conds: Vec<ContainerCond>,
    decls: Vec<RawDecl>,
    bg_decls: Vec<BgDecl>,
    font_decls: Vec<RawDecl>,
    panel_decls: Vec<PanelDecl>,
    panel_var_decls: Vec<PanelDecl>,
    label_decls: Vec<LabelDecl>,
    universal_radius_decls: Vec<UniversalRadiusDecl>,
}

#[derive(Clone, Debug)]
struct ContainerCond {
    negated: bool,
    var_name: String,
    expected: String,
}

#[derive(Default)]
struct CollectState {
    /// The theme whose sheets are being read is written in the class names of an older build.
    old_names: bool,
    imports: Vec<String>,
    font_faces: Vec<FontFaceSpec>,
    var_decls: Vec<RawDecl>,
    bg_decls: Vec<BgDecl>,
    font_decls: Vec<RawDecl>,
    panel_decls: Vec<PanelDecl>,
    panel_var_decls: Vec<PanelDecl>,
    label_decls: Vec<LabelDecl>,
    universal_radius_decls: Vec<UniversalRadiusDecl>,
    /// Wallpaper variables (`WALLPAPER_VARS`) a background declaration reads in a rule outside the window's
    /// background boxes whose selector names no retired class.
    wallpaper_reads: HashSet<String>,
    total_rules: usize,
    matched_rules: usize,
    unsupported_rules: usize,
    unsupported_samples: Vec<String>,
    containers: Vec<ContainerBlock>,
    /// The `background-position` steps of each `@keyframes`, as shares of the way through and of the free space.
    keyframes: HashMap<String, Vec<(f32, f32)>>,
    emoji: crate::emoji::Collector,
    order_seq: usize,
    /// How many `@media`, `@supports`, `@layer` and `@container` blocks enclose the rules being read.
    depth: usize,
}

impl CollectState {
    fn in_todays_names<'a>(&self, selector: &'a str) -> Cow<'a, str> {
        if self.old_names { old_names::current(selector) } else { Cow::Borrowed(selector) }
    }
}

/// Extracts all `@import` URLs in source order from a CSS stylesheet.
pub fn extract_imports(css: &str) -> Vec<String> {
    let mut state = CollectState::default();
    parse_sheet(css, Theme::Darker, &mut state, true);
    state.imports
}

/// Compiles one or more CSS stylesheets (in cascade order: imported base first, then theme, then QuickCSS)
/// against `base_theme` (`Dark`, `Light`, `Darker`, `Midnight`).
pub fn compile_stylesheets(sources: &[&str], base_theme: Theme) -> ResolvedTheme {
    compile_themes(&[sources], base_theme)
}

/// [`compile_stylesheets`] for several themes in cascade order, each with all its sheets. Which build's class names a
/// theme is written in is told from its own sheets.
pub fn compile_themes(themes: &[&[&str]], base_theme: Theme) -> ResolvedTheme {
    let mut state = CollectState::default();
    for sheets in themes {
        state.old_names = old_names::are_in(sheets);
        for css in *sheets {
            parse_sheet(css, base_theme, &mut state, false);
        }
    }

    // Pass 1: resolve unconditional custom properties (`--*`) so `@container style(--colors: on)` can be tested.
    let mut raw_vars = apply_decl_cascade(&state.var_decls);
    let mut resolved_vars = resolve_all_vars(&raw_vars, base_theme);

    // Pass 2: evaluate `@container style(...)` blocks against Pass 1 variables and re-cascade matching blocks!
    let mut extra_vars = state.var_decls.clone();
    let mut extra_bg = state.bg_decls.clone();
    let mut extra_font = state.font_decls.clone();
    let mut extra_panel = state.panel_decls.clone();
    let mut extra_panel_vars = state.panel_var_decls.clone();
    let mut extra_labels = state.label_decls.clone();
    let mut extra_universal_radius = state.universal_radius_decls.clone();
    let mut activated_any = false;
    for block in &state.containers {
        if eval_container_conds(&block.conds, &resolved_vars) {
            activated_any = true;
            extra_vars.extend(block.decls.iter().cloned());
            extra_bg.extend(block.bg_decls.iter().cloned());
            extra_font.extend(block.font_decls.iter().cloned());
            extra_panel.extend(block.panel_decls.iter().cloned());
            extra_panel_vars.extend(block.panel_var_decls.iter().cloned());
            extra_labels.extend(block.label_decls.iter().cloned());
            extra_universal_radius.extend(block.universal_radius_decls.iter().cloned());
        }
    }
    if activated_any {
        raw_vars = apply_decl_cascade(&extra_vars);
        resolved_vars = resolve_all_vars(&raw_vars, base_theme);
    }

    // Parse every resolved custom property that evaluates to a CSS color into our token table.
    let mut tokens = HashMap::new();
    for (name, value) in &resolved_vars {
        if let Some(color) = parse_color(value) {
            tokens.insert(name.clone(), color);
        } else if let Some(rgb_color) = parse_bare_rgb_triplet(value) {
            // Many Discord/Vencord themes define `--brand-experiment: 88, 101, 242;`
            if is_color_like_var(name) {
                tokens.insert(name.clone(), rgb_color);
            }
        }
    }

    let root_decls: Vec<RawDecl> = extra_vars
        .iter()
        .filter(|decl| matches!(decl.scope, VariableScope::Root | VariableScope::Universal))
        .cloned()
        .collect();
    derive_official_tokens(&mut tokens, &raw_vars, &apply_decl_cascade(&root_decls), base_theme);

    // Apply bidirectional Legacy BetterDiscord <-> Visual Refresh token aliases without clobbering explicit tokens.
    expand_aliases(&mut tokens);
    spoiler_tokens(&mut tokens, &state.var_decls, base_theme);

    // Resolve UI & code fonts (custom vars take precedence, then `body { font-family }`).
    let font_props = apply_decl_cascade(&extra_font);
    let ui_font = extract_ui_font(&resolved_vars, &font_props);
    let ui_font_weight = font_props.get("font-weight").and_then(|v| {
        let expanded = expand_var_expr(
            v,
            &resolved_vars,
            &mut HashMap::new(),
            &mut HashSet::new(),
            base_theme,
        );
        parse_font_weight(&expanded)
    });
    let ui_letter_spacing = font_props.get("letter-spacing").and_then(|v| {
        let expanded = expand_var_expr(
            v,
            &resolved_vars,
            &mut HashMap::new(),
            &mut HashSet::new(),
            base_theme,
        );
        parse_letter_spacing(&expanded)
    });
    let code_font = extract_code_font(&resolved_vars);

    // Resolve background image / gradient / blur / shading.
    let background = extract_background(&resolved_vars, &extra_bg, &state.wallpaper_reads, base_theme);

    // Order `@font-face` subsets so Basic Latin registers ahead of non-Latin subsets
    // (`latin-ext`, `cyrillic`, `greek`, `vietnamese`) without dropping non-Latin scripts.
    let font_faces = order_font_faces(state.font_faces);

    // Cascade universal `border-radius` declarations (`*` / `*:not(...)`).
    let universal_radius = resolve_universal_radius(&extra_universal_radius, &resolved_vars, base_theme);
    let universal_radius_important = universal_radius.and_then(|(v, imp, _)| imp.then_some(v));

    // Floating-panel geometry from the rules aimed at the main window's panels.
    let resolved_panel_props =
        panel_props(&extra_panel, &extra_panel_vars, &resolved_vars, base_theme);
    let layout = derive_layout(
        &resolved_panel_props,
        crate::layout::ThemeShell::from_vars(&resolved_vars),
        universal_radius_important,
    );
    let radii = derive_radii(&resolved_vars, &resolved_panel_props, universal_radius);
    let panel_labels = derive_panel_labels(&extra_labels, &resolved_vars, base_theme);
    let mut surfaces = derive_surfaces(&resolved_panel_props);
    if background.is_active() {
        surfaces.members_bg = members_over_wallpaper(&resolved_panel_props).or(surfaces.members_bg);
    }
    let frame = derive_frame(&resolved_panel_props);
    let message_card = derive_message_card(&resolved_panel_props);
    for (prop, token) in
        [("background-color", "--mention-background"), ("color", "--mention-foreground")]
    {
        if let Some(value) = resolved_panel_props.get(&(Panel::MentionChip, prop.to_owned()))
            && let Some(color) = parse_color(value)
        {
            tokens.insert(token.to_owned(), color);
        }
    }
    let members_title = resolved_panel_props
        .get(&(Panel::MembersTitle, "content".to_owned()))
        .map(|content| content.trim().trim_matches(['"', '\'']).trim())
        .filter(|title| !title.is_empty() && title.chars().count() <= 40 && *title != "none")
        .map(str::to_owned);
    let chat_card = derive_chat_card(&resolved_panel_props);
    let user_dock = derive_user_dock(&resolved_panel_props);
    let horizontal_guilds = guilds_rotated_horizontal(&resolved_panel_props);
    let icons = derive_icon_tints(&resolved_panel_props);
    let loader = derive_loader(&resolved_panel_props, &state.keyframes);
    let held: Vec<PanelDecl> = extra_panel
        .iter()
        .filter(|d| crate::layout::holds_under_colour_theme(d.panel, &d.decl.name, d.decl.important))
        .cloned()
        .collect();
    let held_props = panel_props(&held, &extra_panel_vars, &resolved_vars, base_theme);
    let colour_theme = UnderColourTheme {
        surfaces: derive_surfaces(&held_props),
        frame: derive_frame(&held_props),
        icons: derive_icon_tints(&held_props),
    };
    // Only a theme's own value: `resolved_vars` also holds the defaults its `var()`s read. Official takes any length,
    // midnight and system24 give 12px; a negative one is dropped and the height kept below 96px. When a theme fixes
    // a rotated horizontal rail onto the top bar, `--custom-app-top-bar-height` reserves space for that rail inside
    // Chromium's bar; gravecord keeps the horizontal rail in its own row, so the title bar stays stock height.
    let own_length = |name: &str, most: f32| {
        raw_vars
            .contains_key(name)
            .then(|| resolved_vars.get(name))
            .flatten()
            .map(String::as_str)
            .and_then(eval_length)
            .filter(|length| *length >= 0.)
            .map(|length| length.min(most))
    };
    let top_bar_height = (!guilds_overlay_top_bar(&resolved_panel_props))
        .then(|| own_length("--custom-app-top-bar-height", 96.))
        .flatten();
    let channel_header_height = own_length("--custom-channel-header-height", 96.);
    // The rows need 160px; a theme that takes the list away with a width of 0 leaves it at its own.
    let member_list_width = own_length("--custom-member-list-width", 420.)
        .filter(|width| *width > 0.)
        .map(|width| width.max(160.));
    let viewport_padding = own_length("--custom-viewport-padding", 96.);

    let custom_vars_count = resolved_vars.len();
    let resolved_tokens = tokens.len();
    let font_faces_count = font_faces.len();

    ResolvedTheme {
        home_fill: layout.and_then(|_| home_fill(&resolved_vars)),
        emoji: std::sync::Arc::new(state.emoji.finish()),
        tokens,
        vars: resolved_vars,
        ui_font,
        ui_font_weight,
        ui_letter_spacing,
        code_font,
        font_faces,
        background,
        layout,
        top_bar_height,
        channel_header_height,
        member_list_width,
        viewport_padding,
        radii,
        panel_labels,
        surfaces,
        frame,
        colour_theme,
        members_title,
        message_card,
        chat_card,
        user_dock,
        horizontal_guilds,
        icons,
        loader,
        diagnostics: ThemeDiagnostics {
            total_rules: state.total_rules,
            matched_rules: state.matched_rules,
            unsupported_rules: state.unsupported_rules,
            resolved_tokens,
            custom_vars_count,
            font_faces_count,
            import_urls: state.imports,
            unsupported_samples: state.unsupported_samples,
        },
    }
}

/// The variables a spoiler is painted with, and the token each one reads.
const SPOILER_TOKENS: [(&str, &str); 3] = [
    (
        "--__spoiler-background-color--hidden",
        "--spoiler-hidden-background",
    ),
    (
        "--__spoiler-background-color--hidden--hover",
        "--spoiler-hidden-background-hover",
    ),
    (
        "--__spoiler-background-color--revealed",
        "--background-mod-subtle",
    ),
];

/// Discord declares a spoiler's colors on `:root` (`--__spoiler-background-color--hidden:
/// var(--spoiler-hidden-background)`), so the token is read there once and everything below inherits the result. A
/// theme that sets the token lower down changes nothing: on `body`, or in a `@container` block, which never matches
/// the root itself. Midnight does that, with yellow as a placeholder.
fn spoiler_tokens(tokens: &mut HashMap<String, u32>, decls: &[RawDecl], base_theme: Theme) {
    let at_root: Vec<RawDecl> = decls
        .iter()
        .filter(|decl| decl.scope == VariableScope::Root)
        .cloned()
        .collect();
    let raw = apply_decl_cascade(&at_root);
    for (painted, token) in SPOILER_TOKENS {
        let color = tokens.get(painted).copied().or_else(|| {
            raw.contains_key(token)
                .then(|| {
                    resolve_var_key(
                        token,
                        &raw,
                        &mut HashMap::new(),
                        &mut HashSet::new(),
                        base_theme,
                        0,
                    )
                })
                .and_then(|value| parse_color(&value))
        });
        // The app paints the cover with the plain token.
        let names = [painted, token];
        let names = if token == "--background-mod-subtle" {
            &names[..1]
        } else {
            &names[..]
        };
        for name in names {
            match color {
                Some(color) => tokens.insert((*name).to_owned(), color),
                None => tokens.remove(*name),
            };
        }
    }
}

fn parse_sheet(css: &str, base_theme: Theme, state: &mut CollectState, imports_only: bool) {
    let mut input = ParserInput::new(css);
    let mut parser = Parser::new(&mut input);
    parse_rule_list(&mut parser, base_theme, state, imports_only, None);
}

fn parse_rule_list(
    parser: &mut Parser<'_, '_>,
    base_theme: Theme,
    state: &mut CollectState,
    imports_only: bool,
    active_container: Option<&mut ContainerBlock>,
) {
    let mut active_container = active_container;
    while !parser.is_exhausted() {
        let start = parser.position();
        let Ok(tok) = parser.next().cloned() else {
            break;
        };
        match tok {
            Token::AtKeyword(ref kw) => {
                let kw_lower = kw.to_ascii_lowercase();
                parse_at_rule(
                    parser,
                    &kw_lower,
                    base_theme,
                    state,
                    imports_only,
                );
            }
            Token::Semicolon => {}
            _ => {
                // Qualified rule: read prelude up to '{' or ';'
                let prelude_start = start;
                skip_nested_if_needed(parser, &tok);
                let mut hit_block = false;
                let mut prelude_end = parser.position();
                while !parser.is_exhausted() {
                    let pos_before = parser.position();
                    match parser.next().cloned() {
                        Ok(Token::CurlyBracketBlock) => {
                            prelude_end = pos_before;
                            hit_block = true;
                            break;
                        }
                        Ok(Token::Semicolon) => {
                            break;
                        }
                        Ok(other) => {
                            skip_nested_if_needed(parser, &other);
                        }
                        Err(_) => break,
                    }
                }
                if !hit_block {
                    continue;
                }
                let written = parser.slice(prelude_start..prelude_end).trim();
                if imports_only {
                    let _ = parser.parse_nested_block(|nested| {
                        skip_block(nested);
                        Ok::<_, cssparser::ParseError<'_, ()>>(())
                    });
                    continue;
                }
                state.total_rules += 1;
                // The text before the block holds the comments written above it as well.
                let bare = without_comments(written);
                let emoji = crate::emoji::Collector::names_emoji(&bare);
                // An emoji goes by its file, and a theme of them has megabytes of selectors.
                let selector = if emoji { Cow::Borrowed(written) } else { state.in_todays_names(written) };
                if emoji || crate::emoji::Collector::names_button(&without_comments(&selector)) {
                    state.matched_rules += 1;
                    let _ = parser.parse_nested_block(|nested| {
                        let decls = parse_declaration_block(nested);
                        // An element shows `content` in place of what it holds and of its background.
                        let picture = ["content", "background-image", "background"].iter().find_map(|wanted| {
                            let (_, value, important) = decls.iter().rev().find(|(name, ..)| name == wanted)?;
                            let url = extract_css_url(value).filter(|url| url.starts_with("https://"))?;
                            Some((url, *important))
                        });
                        // A `@container` block may not hold, which is known only once every sheet is read.
                        if let Some((url, important)) = picture.filter(|_| active_container.is_none()) {
                            if emoji {
                                state.emoji.emoji(&bare, &url, important);
                            } else {
                                state.emoji.button(&url, important);
                            }
                        }
                        Ok::<_, cssparser::ParseError<'_, ()>>(())
                    });
                    continue;
                }
                let scope = match_selector_scope(&selector, base_theme);
                // A list such as `.appMount_gEkNtR, .chatContent_z_gUBg { … }` styles the panels it names too.
                let panels = match_panel_selectors(&selector, base_theme);
                let label_targets = if scope.is_none() && panels.is_empty() {
                    match_panel_label_selectors(&selector, base_theme)
                } else {
                    Vec::new()
                };
                let sheets = match_sheets(&selector, base_theme);
                let _ = parser.parse_nested_block(|nested| {
                    if let Some(scope) = scope {
                        state.matched_rules += 1;
                        let decls = parse_declaration_block(nested);
                        push_sheet_decls(&sheets, &decls, state, &mut active_container);
                        if !panels.is_empty() {
                            push_panel_decls(&panels, decls.clone(), state, &mut active_container);
                        }
                        for (name, value, important) in decls {
                            state.order_seq += 1;
                            let order = state.order_seq;
                            if name.starts_with("--") {
                                let d = RawDecl {
                                    scope: scope.target,
                                    name,
                                    value,
                                    important,
                                    specificity: scope.specificity,
                                    order,
                                };
                                if let Some(ref mut cb) = active_container {
                                    cb.decls.push(d);
                                } else {
                                    state.var_decls.push(d);
                                }
                            } else if scope.allow_bg && BOX_PROPS.contains(&name.as_str()) {
                                for layer in BgLayer::ALL.into_iter().filter(|layer| scope.bg_layers & layer.bit() != 0) {
                                    let d = BgDecl {
                                        of: (layer, BoxPart::Itself),
                                        decl: RawDecl {
                                            scope: VariableScope::Root,
                                            name: name.clone(),
                                            value: value.clone(),
                                            important,
                                            specificity: scope.specificity,
                                            order,
                                        },
                                    };
                                    if let Some(ref mut cb) = active_container {
                                        cb.bg_decls.push(d);
                                    } else {
                                        state.bg_decls.push(d);
                                    }
                                }
                            } else if scope.allow_font
                                && matches!(name.as_str(), "font-family" | "font-weight" | "letter-spacing")
                            {
                                let d = RawDecl {
                                    scope: VariableScope::Root,
                                    name,
                                    value,
                                    important,
                                    specificity: scope.specificity,
                                    order,
                                };
                                if let Some(ref mut cb) = active_container {
                                    cb.font_decls.push(d);
                                } else {
                                    state.font_decls.push(d);
                                }
                            } else if scope.allow_universal_radius && name == "border-radius" {
                                let d = UniversalRadiusDecl {
                                    decl: RawDecl {
                                        scope: VariableScope::Universal,
                                        name,
                                        value,
                                        important,
                                        specificity: scope.specificity,
                                        order,
                                    },
                                    excludes_avatars: scope.excludes_avatars,
                                };
                                if let Some(ref mut cb) = active_container {
                                    cb.universal_radius_decls.push(d);
                                } else {
                                    state.universal_radius_decls.push(d);
                                }
                            }
                        }
                    } else if !panels.is_empty() {
                        state.matched_rules += 1;
                        let (decls, nested_rules) = parse_declaration_block_with_nested(nested);
                        note_wallpaper_reads(&selector, &decls, state);
                        push_sheet_decls(&sheets, &decls, state, &mut active_container);
                        push_panel_decls(&panels, decls, state, &mut active_container);
                        for (nested_sel, nested_decls) in nested_rules {
                            let nested_sel = state.in_todays_names(&nested_sel);
                            if let Some(hover) = match_nested_label_pseudo(&nested_sel) {
                                push_label_decls(
                                    &panels
                                        .iter()
                                        .filter_map(|&(panel, spec)| {
                                            PanelLabelSlot::from_panel(panel)
                                                .map(|slot| (slot, hover, spec + if hover { 10 } else { 0 }))
                                        })
                                        .collect::<Vec<_>>(),
                                    nested_decls,
                                    state,
                                    &mut active_container,
                                );
                            } else {
                                let composed = compose_nested_selector(&selector, &nested_sel);
                                let sub_panels = match_panel_selectors(&composed, base_theme);
                                if !sub_panels.is_empty() {
                                    push_panel_decls(
                                        &sub_panels,
                                        nested_decls,
                                        state,
                                        &mut active_container,
                                    );
                                }
                            }
                        }
                    } else if !label_targets.is_empty() {
                        state.matched_rules += 1;
                        let decls = parse_declaration_block(nested);
                        push_label_decls(&label_targets, decls, state, &mut active_container);
                    } else {
                        let (decls, nested_rules) = parse_declaration_block_with_nested(nested);
                        note_wallpaper_reads(&selector, &decls, state);
                        let mut matched = !sheets.is_empty();
                        push_sheet_decls(&sheets, &decls, state, &mut active_container);
                        for (nested_sel, nested_decls) in nested_rules {
                            let nested_sel = state.in_todays_names(&nested_sel);
                            let composed = compose_nested_selector(&selector, &nested_sel);
                            let sub_panels = match_panel_selectors(&composed, base_theme);
                            if !sub_panels.is_empty() {
                                matched = true;
                                push_panel_decls(
                                    &sub_panels,
                                    nested_decls,
                                    state,
                                    &mut active_container,
                                );
                            } else {
                                let sub_labels = match_panel_label_selectors(&composed, base_theme);
                                if !sub_labels.is_empty() {
                                    matched = true;
                                    push_label_decls(
                                        &sub_labels,
                                        nested_decls,
                                        state,
                                        &mut active_container,
                                    );
                                }
                            }
                        }
                        if matched {
                            state.matched_rules += 1;
                        } else {
                            state.unsupported_rules += 1;
                            if state.unsupported_samples.len() < 12 && !written.is_empty() {
                                let compact = written.split_whitespace().collect::<Vec<_>>().join(" ");
                                let clipped = if compact.len() > 72 {
                                    format!("{}...", &compact[..compact.floor_char_boundary(69)])
                                } else {
                                    compact
                                };
                                if !state.unsupported_samples.contains(&clipped) {
                                    state.unsupported_samples.push(clipped);
                                }
                            }
                        }
                    }
                    Ok::<_, cssparser::ParseError<'_, ()>>(())
                });
            }
        }
    }
}

fn parse_at_rule(
    parser: &mut Parser<'_, '_>,
    kw_lower: &str,
    base_theme: Theme,
    state: &mut CollectState,
    imports_only: bool,
) {
    let prelude_start = parser.position();
    let mut prelude_end = prelude_start;
    let mut has_block = false;
    while !parser.is_exhausted() {
        let pos_before = parser.position();
        match parser.next().cloned() {
            Ok(Token::Semicolon) => {
                prelude_end = pos_before;
                break;
            }
            Ok(Token::CurlyBracketBlock) => {
                prelude_end = pos_before;
                has_block = true;
                break;
            }
            Ok(other) => {
                skip_nested_if_needed(parser, &other);
                prelude_end = parser.position();
            }
            Err(_) => break,
        }
    }
    let prelude = parser.slice(prelude_start..prelude_end).trim().to_owned();

    match kw_lower {
        "import" => {
            if let Some(url) = extract_css_url(&prelude) {
                state.imports.push(url);
            }
            if has_block {
                let _ = parser.parse_nested_block(|nested| {
                    skip_block(nested);
                    Ok::<_, cssparser::ParseError<'_, ()>>(())
                });
            }
        }
        "font-face" if has_block && !imports_only => {
            let _ = parser.parse_nested_block(|nested| {
                let decls = parse_declaration_block(nested);
                if let Some(spec) = build_font_face(&decls) {
                    state.font_faces.push(spec);
                }
                Ok::<_, cssparser::ParseError<'_, ()>>(())
            });
        }
        // `@property --x { initial-value: v }`: the value a toggle has when no rule sets it, below every rule.
        "property" if has_block && !imports_only => {
            let name = prelude.trim().to_owned();
            let _ = parser.parse_nested_block(|nested| {
                for (prop, value, _) in parse_declaration_block(nested) {
                    if prop == "initial-value" && name.starts_with("--") {
                        state.var_decls.push(RawDecl {
                            scope: VariableScope::Root,
                            name: name.clone(),
                            value,
                            important: false,
                            specificity: 0,
                            order: 0,
                        });
                    }
                }
                Ok::<_, cssparser::ParseError<'_, ()>>(())
            });
        }
        "keyframes" | "-webkit-keyframes" if has_block && !imports_only => {
            let _ = parser.parse_nested_block(|nested| {
                let steps = parse_keyframes(nested, parse_declaration_block);
                if !steps.is_empty() {
                    state.keyframes.insert(prelude.trim_matches(['"', '\'']).to_owned(), steps);
                }
                Ok::<_, cssparser::ParseError<'_, ()>>(())
            });
        }
        "media" if has_block => {
            let matches_media = imports_only || media_matches(&prelude, base_theme);
            let _ = parser.parse_nested_block(|nested| {
                if matches_media {
                    parse_inner_rule_list(nested, base_theme, state, imports_only, None);
                } else {
                    skip_block(nested);
                }
                Ok::<_, cssparser::ParseError<'_, ()>>(())
            });
        }
        "supports" | "layer" if has_block => {
            let _ = parser.parse_nested_block(|nested| {
                parse_inner_rule_list(nested, base_theme, state, imports_only, None);
                Ok::<_, cssparser::ParseError<'_, ()>>(())
            });
        }
        "container" if has_block && !imports_only => {
            if let Some(conds) = parse_container_style_conds(&prelude) {
                let mut block = ContainerBlock {
                    conds,
                    decls: Vec::new(),
                    bg_decls: Vec::new(),
                    font_decls: Vec::new(),
                    panel_decls: Vec::new(),
                    panel_var_decls: Vec::new(),
                    label_decls: Vec::new(),
                    universal_radius_decls: Vec::new(),
                };
                let _ = parser.parse_nested_block(|nested| {
                    parse_inner_rule_list(nested, base_theme, state, false, Some(&mut block));
                    Ok::<_, cssparser::ParseError<'_, ()>>(())
                });
                state.containers.push(block);
            } else {
                let _ = parser.parse_nested_block(|nested| {
                    skip_block(nested);
                    Ok::<_, cssparser::ParseError<'_, ()>>(())
                });
            }
        }
        _ => {
            if has_block {
                let _ = parser.parse_nested_block(|nested| {
                    skip_block(nested);
                    Ok::<_, cssparser::ParseError<'_, ()>>(())
                });
            }
        }
    }
}

/// Reads the rules inside an at-rule's block, or skips them once [`MAX_NESTING`] at-rules enclose it, so a theme
/// can't nest blocks deep enough to run the stack out.
fn parse_inner_rule_list(
    parser: &mut Parser<'_, '_>,
    base_theme: Theme,
    state: &mut CollectState,
    imports_only: bool,
    active_container: Option<&mut ContainerBlock>,
) {
    if state.depth >= MAX_NESTING {
        skip_block(parser);
        return;
    }
    state.depth += 1;
    parse_rule_list(parser, base_theme, state, imports_only, active_container);
    state.depth -= 1;
}

fn skip_nested_if_needed(parser: &mut Parser<'_, '_>, tok: &Token<'_>) {
    if matches!(
        tok,
        Token::Function(_)
            | Token::ParenthesisBlock
            | Token::SquareBracketBlock
            | Token::CurlyBracketBlock
    ) {
        let _ = parser.parse_nested_block(|nested| {
            skip_block(nested);
            Ok::<_, cssparser::ParseError<'_, ()>>(())
        });
    }
}

/// Skips the rest of a block. A block a token opens is skipped by the next `next()` without recursing, however deep
/// it nests.
fn skip_block(parser: &mut Parser<'_, '_>) {
    while parser.next().is_ok() {}
}

type ParsedDecl = (String, String, bool);
type NestedRule = (String, Vec<ParsedDecl>);

fn parse_declaration_block(parser: &mut Parser<'_, '_>) -> Vec<ParsedDecl> {
    parse_declaration_block_inner(parser, false).0
}

fn parse_declaration_block_with_nested(
    parser: &mut Parser<'_, '_>,
) -> (Vec<ParsedDecl>, Vec<NestedRule>) {
    parse_declaration_block_inner(parser, true)
}

/// Parses `prop: value [!important];` declarations inside a `{ ... }` block.
/// When `capture_nested` is true, nested `&... { ... }` rules are also collected.
fn parse_declaration_block_inner(
    parser: &mut Parser<'_, '_>,
    capture_nested: bool,
) -> (Vec<ParsedDecl>, Vec<NestedRule>) {
    let mut out = Vec::new();
    let mut nested_out = Vec::new();
    while !parser.is_exhausted() {
        let start = parser.position();
        let Ok(tok) = parser.next().cloned() else {
            break;
        };
        match tok {
            Token::Ident(ref name) => {
                let prop_name = name.to_string();
                // Expect ':'
                match parser.next() {
                    Ok(Token::Colon) => {}
                    Ok(Token::CurlyBracketBlock) => {
                        let _ = parser.parse_nested_block(|nested| {
                            skip_block(nested);
                            Ok::<_, cssparser::ParseError<'_, ()>>(())
                        });
                        continue;
                    }
                    Ok(Token::Semicolon) | Err(_) => continue,
                    Ok(_) => {
                        skip_until_semi_or_block(parser);
                        continue;
                    }
                }
                let val_start = parser.position();
                let mut val_end = val_start;
                let mut nested_block = false;
                while !parser.is_exhausted() {
                    let pos_before = parser.position();
                    match parser.next().cloned() {
                        Ok(Token::Semicolon) => {
                            val_end = pos_before;
                            break;
                        }
                        Ok(Token::CurlyBracketBlock) => {
                            nested_block = true;
                            let _ = parser.parse_nested_block(|nested| {
                                skip_block(nested);
                                Ok::<_, cssparser::ParseError<'_, ()>>(())
                            });
                            break;
                        }
                        Ok(other) => {
                            skip_nested_if_needed(parser, &other);
                            val_end = parser.position();
                        }
                        Err(_) => break,
                    }
                }
                if nested_block {
                    continue;
                }
                let raw_val = parser.slice(val_start..val_end).trim();
                let (clean_val, important) = strip_important(raw_val);
                if !clean_val.is_empty() {
                    let norm_name = if prop_name.starts_with("--") {
                        prop_name
                    } else {
                        prop_name.to_ascii_lowercase()
                    };
                    out.push((norm_name, clean_val.to_owned(), important));
                }
            }
            Token::Delim('&' | '.' | '>' | '+' | '~' | '*')
            | Token::Colon
            | Token::IDHash(_)
            | Token::Hash(_)
            | Token::SquareBracketBlock
                if capture_nested =>
            {
                skip_nested_if_needed(parser, &tok);
                let mut sel_end = parser.position();
                let mut hit_block = false;
                while !parser.is_exhausted() {
                    let pos_before = parser.position();
                    match parser.next().cloned() {
                        Ok(Token::CurlyBracketBlock) => {
                            sel_end = pos_before;
                            hit_block = true;
                            break;
                        }
                        Ok(Token::Semicolon) => break,
                        Ok(other) => {
                            skip_nested_if_needed(parser, &other);
                            sel_end = parser.position();
                        }
                        Err(_) => break,
                    }
                }
                if hit_block {
                    let sel = parser.slice(start..sel_end).trim().to_owned();
                    let _ = parser.parse_nested_block(|nested| {
                        let decls = parse_declaration_block(nested);
                        if !decls.is_empty() {
                            nested_out.push((sel, decls));
                        }
                        Ok::<_, cssparser::ParseError<'_, ()>>(())
                    });
                }
            }
            Token::CurlyBracketBlock => {
                let _ = parser.parse_nested_block(|nested| {
                    skip_block(nested);
                    Ok::<_, cssparser::ParseError<'_, ()>>(())
                });
            }
            Token::Semicolon => {}
            _ => {
                skip_until_semi_or_block(parser);
            }
        }
    }
    (out, nested_out)
}

fn skip_until_semi_or_block(parser: &mut Parser<'_, '_>) {
    while let Ok(tok) = parser.next().cloned() {
        match tok {
            Token::Semicolon => break,
            Token::CurlyBracketBlock => {
                let _ = parser.parse_nested_block(|nested| {
                    skip_block(nested);
                    Ok::<_, cssparser::ParseError<'_, ()>>(())
                });
                break;
            }
            other => skip_nested_if_needed(parser, &other),
        }
    }
}

fn strip_important(s: &str) -> (&str, bool) {
    let trimmed = s.trim();
    if let Some(idx) = trimmed.rfind('!')
        && trimmed[idx + 1..].trim().eq_ignore_ascii_case("important")
    {
        return (trimmed[..idx].trim(), true);
    }
    (trimmed, false)
}

#[derive(Clone, Copy)]
struct ScopeMatch {
    target: VariableScope,
    specificity: u16,
    allow_bg: bool,
    /// The window background boxes (`BgLayer::bit`) the selector's branches end on.
    bg_layers: u8,
    allow_font: bool,
    allow_universal_radius: bool,
    excludes_avatars: bool,
}

fn push_panel_decls(
    panels: &[(Panel, u16)],
    decls: Vec<(String, String, bool)>,
    state: &mut CollectState,
    active_container: &mut Option<&mut ContainerBlock>,
) {
    for (name, value, important) in decls {
        if name.starts_with("--") {
            for &(panel, specificity) in panels {
                state.order_seq += 1;
                let d = PanelDecl {
                    panel,
                    decl: RawDecl {
                        scope: VariableScope::Root,
                        name: name.clone(),
                        value: value.clone(),
                        important,
                        specificity,
                        order: state.order_seq,
                    },
                };
                if let Some(cb) = active_container.as_deref_mut() {
                    cb.panel_var_decls.push(d);
                } else {
                    state.panel_var_decls.push(d);
                }
            }
            continue;
        }
        let loader = LOADER_PROPS.contains(&name.as_str()) && panels.iter().any(|(panel, _)| panel.is_loader());
        if !loader && !PANEL_PROPS.contains(&name.as_str()) {
            continue;
        }
        let hides = matches!(name.as_str(), "display" | "opacity");
        for (longhand, side) in expand_box_shorthand(&name, &value) {
            for &(panel, specificity) in panels {
                let panel = match panel {
                    Panel::HeaderBarWeak if important => Panel::HeaderBar,
                    // Official's timestamp rules set no `display`, and an `opacity` only on the time that shows on
                    // hover anyway, so any rule that sets one wins.
                    Panel::TimestampWeak if important || hides => Panel::Timestamp,
                    Panel::TimestampAltWeak if important || hides => Panel::TimestampAlt,
                    Panel::TimestampCompactWeak if important || hides => Panel::TimestampCompact,
                    Panel::HeaderBarWeak
                    | Panel::TimestampWeak
                    | Panel::TimestampAltWeak
                    | Panel::TimestampCompactWeak => continue,
                    // Official's own fills: `.wrapper_TNyK-N:hover .link_TNyK-N` and `.modeSelected_TNyK-N
                    // .link_TNyK-N` (f4b2f93f).
                    Panel::ChannelLink(RowState::Hover) if specificity < 30 && !important => continue,
                    Panel::ChannelLink(RowState::Selected) if specificity < 20 && !important => continue,
                    // Official's `.isUnread_4TfzT5 .content_4TfzT5` has a colour alone (560338).
                    Panel::DateLabelUnread if longhand == "color" && specificity < 20 && !important => continue,
                    panel => panel,
                };
                state.order_seq += 1;
                // The shorthand in popup and sidebar rules is a solid fill. Put it on the
                // same cascade as background-color, leaving panel images and gradients to
                // the regular background code. On the frame boxes, the header bar and the
                // chat only a value without an image is a fill.
                let name = if longhand == "background" && panel == Panel::LoaderArt {
                    "background-image".to_owned()
                } else if longhand == "background" {
                    let row_fill =
                        matches!(panel, Panel::ChannelRow(_) | Panel::ChannelLink(_) | Panel::ChannelLinkMark);
                    let frame_fill = row_fill || matches!(
                        panel,
                        Panel::Guilds
                            | Panel::SidebarList
                            | Panel::Panels
                            | Panel::Chat
                            | Panel::HeaderBar
                            | Panel::ChatContent
                            | Panel::ChatCard
                            | Panel::Members
                            | Panel::Composer
                            | Panel::ComposerBackdrop
                            | Panel::ComposerInner
                            | Panel::ComposerButtonsPill
                            | Panel::TitleBar
                            | Panel::MentionFill
                            | Panel::MentionFillHover
                            | Panel::MentionMark
                            | Panel::MentionChip
                            | Panel::RailDivider
                            | Panel::UserButtons
                            | Panel::AccountButton
                            | Panel::MessageContent
                            | Panel::DmItemSelected
                            | Panel::DmItemSelectedBefore
                            | Panel::MemberGroupLabel
                            | Panel::MembersInner
                            | Panel::CategoryRow
                            | Panel::DateLabel
                            | Panel::DateLabelUnread
                    )
                        && !side.to_ascii_lowercase().contains("url(")
                        && !side.to_ascii_lowercase().contains("gradient(");
                    if !frame_fill
                        && !matches!(
                            panel,
                            Panel::Menu
                                | Panel::Tooltip
                                | Panel::Picker
                                | Panel::Autocomplete
                                | Panel::Inbox
                                | Panel::Toolbar
                                | Panel::Suggestions
                                | Panel::SettingsSidebar
                                | Panel::SettingsSearch
                        )
                    {
                        continue;
                    }
                    "background-color".to_owned()
                } else {
                    longhand.clone()
                };
                let d = PanelDecl {
                    panel,
                    decl: RawDecl {
                        scope: VariableScope::Root,
                        name,
                        value: side.clone(),
                        important,
                        specificity,
                        order: state.order_seq,
                    },
                };
                if let Some(cb) = active_container.as_deref_mut() {
                    cb.panel_decls.push(d);
                } else {
                    state.panel_decls.push(d);
                }
            }
        }
    }
}

/// Composes a CSS Nesting child selector list against its parent selector list.
fn compose_nested_selector(parent_list: &str, child_list: &str) -> String {
    // A crafted theme must not multiply selectors without bound; an empty result matches nothing.
    const MAX_NESTED_SELECTOR_BYTES: usize = 4096;
    const MAX_COMPOSED_SELECTOR_BYTES: usize = 64 * 1024;
    if parent_list.len() > MAX_NESTED_SELECTOR_BYTES || child_list.len() > MAX_NESTED_SELECTOR_BYTES
    {
        return String::new();
    }
    let parent_clean = strip_css_comments(parent_list);
    let child_clean = strip_css_comments(child_list);
    let mut budget = MAX_COMPOSED_SELECTOR_BYTES;
    let mut parts = Vec::new();
    for parent in split_top_level(&parent_clean, ',') {
        let p = parent.trim();
        if p.is_empty() {
            continue;
        }
        for child in split_top_level(&child_clean, ',') {
            let c = child.trim();
            if c.is_empty() {
                continue;
            }
            let need = if c.contains('&') {
                c.len() + c.matches('&').count() * p.len()
            } else {
                p.len() + 1 + c.len()
            };
            if need > budget {
                return String::new();
            }
            budget -= need;
            if c.contains('&') {
                parts.push(c.replace('&', p));
            } else {
                parts.push(format!("{p} {c}"));
            }
        }
    }
    parts.join(", ")
}

fn push_label_decls(
    targets: &[(PanelLabelSlot, bool, u16)],
    decls: Vec<(String, String, bool)>,
    state: &mut CollectState,
    active_container: &mut Option<&mut ContainerBlock>,
) {
    for (name, value, important) in decls {
        if !LABEL_PROPS.contains(&name.as_str()) {
            continue;
        }
        for (longhand, side) in expand_box_shorthand(&name, &value) {
            let prop_name = if longhand == "background" {
                "background-color".to_owned()
            } else {
                longhand
            };
            for &(slot, hover, specificity) in targets {
                state.order_seq += 1;
                let d = LabelDecl {
                    slot,
                    hover,
                    decl: RawDecl {
                        scope: VariableScope::Root,
                        name: prop_name.clone(),
                        value: side.clone(),
                        important,
                        specificity,
                        order: state.order_seq,
                    },
                };
                if let Some(cb) = active_container.as_deref_mut() {
                    cb.label_decls.push(d);
                } else {
                    state.label_decls.push(d);
                }
            }
        }
    }
}

fn match_nested_label_pseudo(selector_list: &str) -> Option<bool> {
    let cleaned = strip_css_comments(selector_list);
    for raw in split_top_level(&cleaned, ',') {
        let compact: String = raw
            .chars()
            .filter(|c| !c.is_ascii_whitespace())
            .collect::<String>()
            .to_ascii_lowercase();
        match compact.as_str() {
            "&::after" | "&:after" | "&::before" | "&:before" => return Some(false),
            "&:hover::after" | "&:hover:after" | "&:hover::before" | "&:hover:before" => {
                return Some(true);
            }
            _ => {}
        }
    }
    None
}

fn without_comments(s: &str) -> Cow<'_, str> {
    if s.contains("/*") { Cow::Owned(strip_css_comments(s)) } else { Cow::Borrowed(s) }
}

fn strip_css_comments(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        if let Some(end) = after.find("*/") {
            rest = &after[end + 2..];
        } else {
            return out;
        }
    }
    out.push_str(rest);
    out
}

/// The most selectors [`expand_selector_lists`] makes of one; a selector whose lists multiply past it stays whole.
const MAX_SELECTOR_BRANCHES: usize = 64;

/// The longest selector in a list that is matched against the root scope and the panels. Real themes stay near 2 KB;
/// a longer one is left unmatched, so expanding its lists can't take long.
const MAX_SELECTOR_BYTES: usize = 4096;

/// One selector per branch of each `:is(a, b)` / `:where(a, b)` list in `sel` (`x :is(a, b) y` gives `x :is(a) y` and
/// `x :is(b) y`): the selector matches when any branch does. When that would make more than
/// [`MAX_SELECTOR_BRANCHES`] selectors, `sel` comes back as it is.
fn expand_selector_lists(sel: &str) -> Vec<String> {
    let mut done = Vec::new();
    let mut pending = vec![sel.to_owned()];
    while let Some(next) = pending.pop() {
        let Some((open, close)) = first_selector_list(&next) else {
            done.push(next);
            continue;
        };
        let branches = split_top_level(&next[open + 1..close], ',');
        // Every selector still pending gives at least one, so this many is the least the expansion ends with.
        if done.len() + pending.len() + branches.len() > MAX_SELECTOR_BRANCHES {
            return vec![sel.to_owned()];
        }
        // The last branch goes on first, so the branches come out in their order.
        for branch in branches.into_iter().rev() {
            pending.push(format!("{}{}{}", &next[..=open], branch, &next[close..]));
        }
    }
    done
}

/// The parentheses of the first `:is()` list with more than one branch in `sel`, else of the first such `:where()`
/// list. A list inside a one-branch list is not looked at.
fn first_selector_list(sel: &str) -> Option<(usize, usize)> {
    let lower = sel.to_ascii_lowercase();
    for marker in [":is(", ":where("] {
        let mut from = 0;
        while let Some(at) = lower[from..].find(marker).map(|i| i + from) {
            let open = at + marker.len() - 1;
            let Some(close) = find_matching_paren(&sel[open..]).map(|i| i + open) else {
                break;
            };
            if split_top_level(&sel[open + 1..close], ',').len() > 1 {
                return Some((open, close));
            }
            from = close;
        }
    }
    None
}

/// The selectors in a list without comments, each `:is()` and `:where()` list expanded, and any longer than
/// [`MAX_SELECTOR_BYTES`] left out.
fn selector_branches(selector_list: &str) -> Vec<String> {
    let cleaned = strip_css_comments(selector_list);
    split_top_level(&cleaned, ',')
        .into_iter()
        .map(str::trim)
        .filter(|sel| sel.len() <= MAX_SELECTOR_BYTES)
        .flat_map(expand_selector_lists)
        .collect()
}

/// Evaluates whether a CSS selector list applies to Gravecord's global root/theme scope.
fn match_selector_scope(selector_list: &str, base_theme: Theme) -> Option<ScopeMatch> {
    let mut best: Option<ScopeMatch> = None;
    for raw_sel in selector_branches(selector_list) {
        if let Some(m) = match_single_selector(raw_sel.trim(), base_theme) {
            best = Some(match best {
                Some(prev) => {
                    let excludes_avatars = match (prev.allow_universal_radius, m.allow_universal_radius) {
                        (true, true) => prev.excludes_avatars && m.excludes_avatars,
                        (true, false) => prev.excludes_avatars,
                        (false, true) => m.excludes_avatars,
                        (false, false) => false,
                    };
                    ScopeMatch {
                        target: prev.target.max(m.target),
                        specificity: (prev.target, prev.specificity)
                            .max((m.target, m.specificity))
                            .1,
                        allow_bg: prev.allow_bg || m.allow_bg,
                        bg_layers: prev.bg_layers | m.bg_layers,
                        allow_font: prev.allow_font || m.allow_font,
                        allow_universal_radius: prev.allow_universal_radius
                            || m.allow_universal_radius,
                        excludes_avatars,
                    }
                }
                None => m,
            });
        }
    }
    best
}

/// Recognize only these relationships, leaving unrelated ancestors to
/// the unsupported-selector diagnostics. Root scopes are checked below.
fn interaction_selector(parts: &[&str]) -> Option<(Panel, usize)> {
    let hover = match parts {
        [.., ".wrapper_TNyK-N:hover", ".link_TNyK-N"] => (Panel::ChannelHover, 2),
        [.., ".wrapper_TNyK-N:hover", ".unread_TNyK-N"] => (Panel::UnreadDotHover, 2),
        [.., ".wrapper_TNyK-N:hover", ".name_TNyK-N"] => (Panel::ChannelNameHover, 2),
        [
            ..,
            ".modeSelected_TNyK-N" | ".wrapper_TNyK-N.modeSelected_TNyK-N",
            ".name_TNyK-N",
        ] => (Panel::ChannelNameSelected, 2),
        [.., ".typeThread_TNyK-N", ".unread_TNyK-N"] => (Panel::ThreadDot, 2),
        [
            ..,
            ".wrapper_TNyK-N.typeThread_TNyK-N:hover",
            ".unread_TNyK-N",
        ] => (Panel::ThreadDotHover, 2),
        [.., ".side_6zZYhF", ".item_6zZYhF:hover"] => (Panel::SettingsHover, 2),
        [
            ..,
            ".vc-switch-container",
            ".vc-switch-slider",
            "rect[fill='white']" | "rect[fill=\"white\"]",
        ] => (Panel::PluginThumbOff, 3),
        [
            ..,
            ".vc-switch-container.vc-switch-checked",
            ".vc-switch-slider",
            "rect[fill='white']" | "rect[fill=\"white\"]",
        ] => (Panel::PluginThumbOn, 3),
        [.., ".isUnread_4TfzT5" | ".divider_4TfzT5.isUnread_4TfzT5", ".content_4TfzT5"] => (Panel::DateLabelUnread, 2),
        [.., ".svg_hqZPsU", "mask"] => (Panel::GuildIconMask, 2),
        [.., ".wrapper_XpIUHy", "svg", "foreignObject"] => (Panel::Avatar, 3),
        [.., ".svg_SZ8p4i", "foreignObject"] => (Panel::MaskedArt, 2),
        [.., ".container_FrbQJp", ".container_ybUK7Z"] => (Panel::SideChatHeader, 2),
        [.., ".content_oDjP9R", ".spinner_oDjP9R"] => (Panel::LoaderSpinner, 2),
        [.., ".content_oDjP9R", ".text_oDjP9R"] => (Panel::LoaderText, 2),
        [.., ".svg_XpIUHy", "foreignObject"] => (Panel::Avatar, 2),
        [.., ".svg_XpIUHy", "rect" | "circle" | "g"] => (Panel::AvatarStatusHide, 2),
        [.., ".chat_z_gUBg", ".subtitleContainer_z_gUBg"] => (Panel::ChatHeader, 2),
        [.., ".content_z_gUBg", ".membersWrap_86es0b"] => (Panel::Members, 2),
        [.., ".container_zrUwGA", ".container_ybUK7Z"] => (Panel::FriendsHeader, 2),
        [.., ".fixedContent_cR4ic2", ".wrapper_UcGqzv"] => (Panel::SettingsSearch, 2),
        [
            ..,
            ".form_z_gUBg",
            ".channelTextArea_z_gUBg" | ".channelTextArea_2x8-Qn",
            ".scrollableContainer_2x8-Qn",
        ] => (Panel::ComposerInner, 3),
        [.., ".channelTextArea_z_gUBg" | ".channelTextArea_2x8-Qn", ".scrollableContainer_2x8-Qn"] => {
            (Panel::ComposerInner, 2)
        }
        [.., ".form_z_gUBg", ".channelTextArea_z_gUBg" | ".channelTextArea_2x8-Qn"] => (Panel::Composer, 2),
        [
            ..,
            ".contents_2i8Bfm" | ".cozy_2i8Bfm" | ".wrapper_2i8Bfm" | ".message_SY_P2T",
            ".messageContent_2i8Bfm",
        ] => (Panel::MessageContent, 2),
        _ => return None,
    };
    Some(hover)
}

/// Recognizes `::before` / `::after` (and `:hover::after` etc.) on known main-window panels for border labels.
fn match_panel_label_selectors(
    selector_list: &str,
    base_theme: Theme,
) -> Vec<(PanelLabelSlot, bool, u16)> {
    let cleaned = strip_css_comments(selector_list);
    let mut out: Vec<(PanelLabelSlot, bool, u16)> = Vec::new();
    for raw_sel in split_top_level(&cleaned, ',') {
        let segments: Vec<&str> = raw_sel
            .split(|c: char| c.is_ascii_whitespace() || c == '>')
            .filter(|s| !s.is_empty())
            .collect();
        let Some((&last, rest)) = segments.split_last() else {
            continue;
        };
        let lower = last.to_ascii_lowercase();
        let (base_len, hover) = if let Some(prefix) = lower.strip_suffix(":hover::after")
            .or_else(|| lower.strip_suffix(":hover:after"))
            .or_else(|| lower.strip_suffix(":hover::before"))
            .or_else(|| lower.strip_suffix(":hover:before"))
        {
            (prefix.len(), true)
        } else if let Some(prefix) = lower.strip_suffix("::after")
            .or_else(|| lower.strip_suffix(":after"))
            .or_else(|| lower.strip_suffix("::before"))
            .or_else(|| lower.strip_suffix(":before"))
        {
            (prefix.len(), false)
        } else {
            continue;
        };
        let class_token = &last[..base_len];
        let (panel, scopes, mut specificity) = match (class_token, rest) {
            (".container_ybUK7Z", [prefix @ .., ".container_zrUwGA"]) => {
                (Panel::FriendsHeader, prefix, 20u16)
            }
            (".container_ybUK7Z", [prefix @ .., ".container_FrbQJp"]) => {
                (Panel::SideChatHeader, prefix, 20u16)
            }
            _ => {
                let Some(panel) = class_token.strip_prefix('.').and_then(panel_of_class) else {
                    continue;
                };
                match (panel, rest) {
                    (Panel::ChatHeader, [prefix @ .., ".chat_z_gUBg"]) => (panel, prefix, 20u16),
                    (Panel::Members, [prefix @ .., ".content_z_gUBg"]) => (panel, prefix, 20u16),
                    (_, prefix) => (panel, prefix, 10u16),
                }
            }
        };
        let Some(slot) = PanelLabelSlot::from_panel(panel) else {
            continue;
        };
        if hover {
            specificity = specificity.saturating_add(10);
        }
        let mut scoped = true;
        for seg in scopes {
            match match_single_selector(seg, base_theme) {
                Some(m) => specificity = specificity.saturating_add(m.specificity),
                None => {
                    scoped = false;
                    break;
                }
            }
        }
        if !scoped {
            continue;
        }
        match out.iter_mut().find(|(s, h, _)| *s == slot && *h == hover) {
            Some(entry) => entry.2 = entry.2.max(specificity),
            None => out.push((slot, hover, specificity)),
        }
    }
    out
}

/// Splits a single selector into compound segments at top-level whitespace or `>`, keeping
/// spaces and `>` inside `[...]` and `(...)` intact (e.g. `[class*=" chat_"]`, `:has(> .x)`).
fn split_selector_segments(sel: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut paren = 0i32;
    let mut bracket = 0i32;
    let mut quote: Option<char> = None;
    let mut start: Option<usize> = None;
    for (idx, ch) in sel.char_indices() {
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => {
                if start.is_none() {
                    start = Some(idx);
                }
                quote = Some(ch);
            }
            '(' => {
                if start.is_none() {
                    start = Some(idx);
                }
                paren += 1;
            }
            ')' => paren = (paren - 1).max(0),
            '[' => {
                if start.is_none() {
                    start = Some(idx);
                }
                bracket += 1;
            }
            ']' => bracket = (bracket - 1).max(0),
            c if (c.is_ascii_whitespace() || c == '>') && paren == 0 && bracket == 0 => {
                if let Some(st) = start.take() {
                    out.push(&sel[st..idx]);
                }
            }
            _ => {
                if start.is_none() {
                    start = Some(idx);
                }
            }
        }
    }
    if let Some(st) = start {
        out.push(&sel[st..]);
    }
    out
}

/// Extracts the class prefix from an attribute class selector such as `[class^="chat_"]`,
/// `[class*=" chat_"]`, `main[class*="chatContent_"]`, or `:is([class^="guilds_"])`, along with
/// its trailing pseudo-element (`::before`/`::after`), optional `:has(...)` argument, and whether
/// it carries interactive state (`:hover`, `:active`, `:focus`, `[aria-...]`).
struct AttrClassSeg<'a> {
    prefix: &'a str,
    pseudo: Option<&'a str>,
    has_arg: Option<&'a str>,
    not_arg: Option<&'a str>,
    stateful: bool,
}

fn parse_attr_class_seg<'a>(raw: &'a str) -> Option<AttrClassSeg<'a>> {
    let mut s = raw.trim();
    // Strip trailing `::before` / `::after` / `:before` / `:after`.
    let (body, pseudo) = if let Some(b) = s.strip_suffix("::before") {
        (b, Some("::before"))
    } else if let Some(b) = s.strip_suffix("::after") {
        (b, Some("::after"))
    } else if let Some(b) = s.strip_suffix(":before") {
        (b, Some(":before"))
    } else if let Some(b) = s.strip_suffix(":after") {
        (b, Some(":after"))
    } else {
        (s, None)
    };
    s = body;
    // Strip optional leading element tag (`nav`, `main`, `section`, `header`, `div`, `form`, `ul`, `li`).
    if let Some(idx) = s.find([':', '[', '.']) {
        let tag = &s[..idx];
        if !tag.is_empty() && tag.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            s = &s[idx..];
        }
    }
    // Unwrap a single-branch `:is(...)` or `:where(...)` around the compound.
    for prefix in [":is(", ":where("] {
        if let Some(rest) = s.strip_prefix(prefix)
            && let Some(close) = find_matching_paren(&s[prefix.len() - 1..])
            && prefix.len() - 1 + close + 1 == s.len()
        {
            s = rest[..close - 1].trim();
            break;
        }
    }

    // Peel off trailing `:has(...)`, `:not(...)`, `:hover`, `[role=...]`, etc. while locating the `[class...]` matcher.
    let mut prefix: Option<&str> = None;
    let mut has_arg: Option<&str> = None;
    let mut not_arg: Option<&str> = None;
    let mut stateful = false;
    let mut cursor = s;
    while !cursor.is_empty() {
        if cursor.starts_with('[') {
            let end = cursor.find(']')?;
            let inside = cursor[1..end].trim();
            cursor = &cursor[end + 1..];
            if let Some(rest) = inside
                .strip_prefix("class^=")
                .or_else(|| inside.strip_prefix("class*="))
            {
                let val = rest.trim().trim_matches(['"', '\'']).trim();
                if !val.is_empty() {
                    prefix = Some(val);
                }
            } else if inside.starts_with("aria-") {
                stateful = true;
            } else if inside.starts_with("role=") || inside.starts_with("data-list-id=") {
                // Structural attribute qualifiers (`[role="list"]`, `[data-list-id="guildsnav"]`).
            } else {
                return None;
            }
            continue;
        }
        if let Some(rest) = cursor.strip_prefix(":has(") {
            let close = find_matching_paren(&cursor[4..])?;
            has_arg = Some(rest[..close - 1].trim());
            cursor = &cursor[4 + close + 1..];
            continue;
        }
        if let Some(rest) = cursor.strip_prefix(":not(") {
            let close = find_matching_paren(&cursor[4..])?;
            not_arg = Some(rest[..close - 1].trim());
            cursor = &cursor[4 + close + 1..];
            continue;
        }
        if let Some(rest) = cursor.strip_prefix(":is(").or_else(|| cursor.strip_prefix(":where(")) {
            let open_off = cursor.find('(')?;
            let close = find_matching_paren(&cursor[open_off..])?;
            let inner = rest[..close - 1].trim();
            let p = parse_attr_class_seg(inner)?;
            prefix = prefix.or(Some(p.prefix));
            stateful |= p.stateful;
            cursor = &cursor[open_off + close + 1..];
            continue;
        }
        if cursor.starts_with(':') {
            let end = cursor[1..]
                .find([':', '[', '.'])
                .map_or(cursor.len(), |i| i + 1);
            let pseudo_cls = &cursor[..end];
            cursor = &cursor[end..];
            if matches!(
                pseudo_cls.to_ascii_lowercase().as_str(),
                ":hover" | ":active" | ":focus" | ":focus-visible" | ":focus-within"
            ) {
                stateful = true;
            } else {
                return None;
            }
            continue;
        }
        return None;
    }
    Some(AttrClassSeg {
        prefix: prefix?,
        pseudo,
        has_arg,
        not_arg,
        stateful,
    })
}

/// Whether `seg` is a real Discord DOM wrapper ancestor of `panel` (e.g. `base_ > content_ > sidebar_`
/// above `panels_`, or `chat_ > chatContent_ > form` above `channelTextArea_`). Unrelated containers
/// like `.user-profile-popout` or `.formContainer_owUmX8` return `false`.
fn is_structural_ancestor(panel: Panel, seg: &str) -> bool {
    let lower = seg.trim().to_ascii_lowercase();
    if lower == "form" {
        return matches!(
            panel,
            Panel::Composer
                | Panel::ComposerBackdrop
                | Panel::ComposerButtonsPill
                | Panel::ComposerInner
                | Panel::ComposerGift
                | Panel::ComposerApps
                | Panel::Icon(IconBox::ComposerButton, _)
        );
    }
    if lower == "[data-list-id=\"guildsnav\"]" || lower == "[data-list-id='guildsnav']" {
        return matches!(panel, Panel::Guilds | Panel::GuildScroller | Panel::RailDivider);
    }
    if let Some(cls) = seg.strip_prefix('.') {
        return matches!(
            (panel, cls),
            (Panel::Members, "chat_z_gUBg" | "content_z_gUBg" | "membersWrap_86es0b")
                | (Panel::MembersInner, "container_86es0b" | "membersWrap_86es0b")
                | (Panel::DateLabel, "divider_4TfzT5")
                | (Panel::ChatHeader | Panel::ChatContent | Panel::ChatCard, "chat_z_gUBg")
                | (Panel::SidebarList | Panel::Panels | Panel::UserButtons, "sidebar_pog62O")
                | (Panel::UserButtons, "panels_pog62O")
        );
    }
    if matches!(
        panel,
        Panel::MentionFill | Panel::MentionFillHover | Panel::MentionMark | Panel::MentionChip
    ) {
        return lower.starts_with("li[id^=\"chat-messages-");
    }
    let Some(attr) = parse_attr_class_seg(seg) else {
        return false;
    };
    if attr.pseudo.is_some() || attr.stateful || attr.has_arg.is_some() || attr.not_arg.is_some() {
        return false;
    }
    matches!(
        (panel, attr.prefix),
        (Panel::Sidebar | Panel::Page, "base_" | "content_")
            | (Panel::TitleBar, "base_")
            | (Panel::CategoryLabel, "containerDefault_" | "mainContent_")
            | (Panel::MemberGroupLabel, "membersWrap_")
            | (Panel::SidebarList | Panel::Panels, "base_" | "content_" | "sidebar_")
            | (Panel::UserButtons, "base_" | "content_" | "sidebar_" | "panels_")
            | (Panel::Chat, "base_" | "content_" | "page_")
            | (
                Panel::ChatHeader | Panel::ChatContent | Panel::ChatCard | Panel::Members,
                "base_" | "content_" | "page_" | "chat_",
            )
            | (Panel::Members, "membersWrap_")
            | (
                Panel::Composer
                    | Panel::ComposerBackdrop
                    | Panel::ComposerButtonsPill
                    | Panel::ComposerInner,
                "base_" | "content_" | "page_" | "chat_" | "chatContent_" | "form_" | "channelBottomBarArea_",
            )
            | (Panel::ComposerInner, "channelTextArea_")
            | (
                Panel::Icon(IconBox::HeaderBar, _),
                "base_" | "content_" | "page_" | "chat_" | "subtitleContainer_" | "toolbar_",
            )
            | (
                Panel::Icon(IconBox::ComposerButton, _) | Panel::ComposerGift | Panel::ComposerApps,
                "base_" | "content_" | "page_" | "chat_" | "chatContent_" | "form_" | "channelTextArea_" | "buttons_" | "attachWrapper_",
            )
            | (
                Panel::SearchBar,
                "base_" | "content_" | "page_" | "chat_" | "subtitleContainer_" | "toolbar_" | "search_",
            )
            | (Panel::RailDivider, "guilds_" | "scroller_")
    )
}

/// Matches attribute-class panel selectors (`[class^="chatContent_"]`, `main[class*="chatContent_"]::before`,
/// `[class*="panels_"] [class*="buttons_"]`, `[class*="accountPopoutButtonWrapper_"]`, etc.).
fn attr_panel_selector<'a>(segments: &'a [&'a str]) -> Option<(Panel, &'a [&'a str], u16)> {
    let (&last, rest) = segments.split_last()?;
    // `subtitleContainer_ > section` -> `Panel::ChatHeader`
    if last.eq_ignore_ascii_case("section")
        && let Some((&parent, before)) = rest.split_last()
        && let Some(p) = parse_attr_class_seg(parent)
        && p.prefix == "subtitleContainer_"
        && p.pseudo.is_none()
        && !p.stateful
        && p.has_arg.is_none()
    {
        return Some((Panel::ChatHeader, before, 11));
    }
    // Official's own chip is `.wrapper_NDaLCQ`, so a rule needs two classes to win.
    if matches!(last, ".mention.interactive" | ".interactive.mention" | ":is(.mention).interactive") {
        return Some((Panel::MentionChip, rest, 20));
    }
    // `chat_:has(member list) > subtitleContainer_ > section::after` -> `Panel::MembersTitle`
    if matches!(last, "section::after" | "section:after")
        && let [before @ .., chat, header] = rest
        && parse_attr_class_seg(header).is_some_and(|p| p.prefix == "subtitleContainer_")
        && parse_attr_class_seg(chat).is_some_and(|p| {
            p.prefix == "chat_" && p.has_arg.is_some_and(|has| has.contains("container_86es0b"))
        })
    {
        return Some((Panel::MembersTitle, before, 32));
    }
    // `form [class*="channelTextArea_"] :is([class*="buttons_"], [class*="attachWrapper_"]) :is(button, [role="button"])`
    let last_unwrapped = last
        .strip_prefix(":is(")
        .and_then(|r| r.strip_suffix(')'))
        .map_or(last, str::trim);
    if matches!(last_unwrapped, "button" | "[role=\"button\"]" | "[role='button']")
        && let Some((&parent, before)) = rest.split_last()
        && let Some(p) = parse_attr_class_seg(parent)
        && matches!(p.prefix, "buttons_" | "attachWrapper_")
        && p.pseudo.is_none()
        && !p.stateful
        && before.iter().any(|s| {
            parse_attr_class_seg(s).is_some_and(|a| a.prefix == "channelTextArea_")
        })
    {
        return Some((Panel::Icon(IconBox::ComposerButton, IconPart::Box), before, 21));
    }

    let seg = parse_attr_class_seg(last)?;
    if seg.stateful {
        let hovered_mention = seg.prefix == "mentioned_"
            && seg.has_arg.is_none()
            && seg.not_arg.is_none()
            && (last.ends_with(":hover::before") || last.ends_with(":hover:before"));
        return hovered_mention.then_some((Panel::MentionFillHover, rest, 31));
    }
    match (seg.prefix, seg.pseudo) {
        ("guilds_", None) if seg.has_arg.is_none() && seg.not_arg.is_none() => {
            Some((Panel::Guilds, rest, 10))
        }
        ("sidebar_", None) if seg.has_arg.is_none() && seg.not_arg.is_none() => {
            Some((Panel::Sidebar, rest, 10))
        }
        ("sidebarList_", None) if seg.has_arg.is_none() && seg.not_arg.is_none() => {
            Some((Panel::SidebarList, rest, 10))
        }
        ("panels_", None) if seg.has_arg.is_none() && seg.not_arg.is_none() => {
            Some((Panel::Panels, rest, 10))
        }
        ("page_", None) if seg.has_arg.is_none() && seg.not_arg.is_none() => {
            Some((Panel::Page, rest, 10))
        }
        ("chat_", None) if seg.has_arg.is_none() && seg.not_arg.is_none() => {
            Some((Panel::Chat, rest, 10))
        }
        ("chatContent_", None) if seg.has_arg.is_none() && seg.not_arg.is_none() => {
            Some((Panel::ChatContent, rest, 10))
        }
        ("chatContent_", Some("::before" | ":before"))
            if seg.has_arg.is_none() && seg.not_arg.is_none() =>
        {
            Some((Panel::ChatCard, rest, 11))
        }
        ("subtitleContainer_", None) if seg.has_arg.is_none() && seg.not_arg.is_none() => {
            Some((Panel::ChatHeader, rest, 10))
        }
        ("membersWrap_", None) if seg.has_arg.is_none() && seg.not_arg.is_none() => {
            Some((Panel::Members, rest, 10))
        }
        ("members_", None)
            if seg.has_arg.is_none()
                && seg.not_arg.is_none()
                && rest.last().is_some_and(|s| {
                    parse_attr_class_seg(s).is_some_and(|a| a.prefix == "membersWrap_")
                }) =>
        {
            Some((Panel::Members, rest, 20))
        }
        ("channelTextArea_", None) if seg.has_arg.is_none() && seg.not_arg.is_none() => {
            Some((Panel::Composer, rest, 10))
        }
        ("channelTextArea_", Some("::before" | ":before"))
            if seg.has_arg.is_none() && seg.not_arg.is_none() =>
        {
            Some((Panel::ComposerBackdrop, rest, 11))
        }
        // The composer without a reply bar or attachments, whose text and buttons get a backdrop each.
        ("channelTextArea_", Some("::after" | ":after"))
            if seg.has_arg.is_none()
                && seg.not_arg.is_some_and(|not| {
                    not.starts_with(":has(")
                        && (not.contains("stackedBars_") || not.contains("channelAttachmentArea_"))
                }) =>
        {
            Some((Panel::ComposerButtonsPill, rest, 11))
        }
        ("mentioned_", Some("::before" | ":before"))
            if seg.has_arg.is_none() && seg.not_arg.is_none() =>
        {
            Some((Panel::MentionFill, rest, 21))
        }
        ("mentioned_", Some("::after" | ":after"))
            if seg.has_arg.is_none() && seg.not_arg.is_none() =>
        {
            Some((Panel::MentionMark, rest, 21))
        }
        ("bar_", None) if seg.has_arg.is_none() && seg.not_arg.is_none() && !rest.is_empty() => {
            Some((Panel::TitleBar, rest, 10))
        }
        ("name_", None)
            if last.starts_with("h3[")
                && seg.has_arg.is_none()
                && seg.not_arg.is_none()
                && rest.last().is_some_and(|s| {
                    parse_attr_class_seg(s).is_some_and(|a| a.prefix == "mainContent_")
                }) =>
        {
            Some((Panel::CategoryLabel, rest, 11))
        }
        ("membersGroup_", None) if seg.has_arg.is_none() && seg.not_arg.is_none() => {
            Some((Panel::MemberGroupLabel, rest, 10))
        }
        ("scrollableContainer_", None) if seg.has_arg.is_none() && seg.not_arg.is_none() => {
            Some((Panel::ComposerInner, rest, 10))
        }
        ("searchBar_", None)
            if seg.has_arg.is_none()
                && seg.not_arg.is_none()
                && rest.last().is_some_and(|s| {
                    parse_attr_class_seg(s).is_some_and(|a| a.prefix == "search_")
                }) =>
        {
            Some((Panel::SearchBar, rest, 20))
        }
        ("guildSeparator", None) if seg.has_arg.is_none() && seg.not_arg.is_none() => {
            Some((Panel::RailDivider, rest, 10))
        }
        ("tutorialContainer_", Some("::after" | ":after" | "::before" | ":before"))
            if seg.has_arg.is_some_and(|h| h.contains("guildsnav___home")) =>
        {
            Some((Panel::RailDivider, rest, 25))
        }
        ("buttons_", None)
            if rest.iter().any(|s| {
                parse_attr_class_seg(s).is_some_and(|a| a.prefix == "panels_")
                    || *s == ".panels_pog62O"
            }) && seg
                .has_arg
                .is_none_or(|h| h.contains("audioButtonParent_")) =>
        {
            Some((Panel::UserButtons, rest, 20))
        }
        ("accountPopoutButtonWrapper_", None) if seg.has_arg.is_none() && seg.not_arg.is_none() => {
            Some((Panel::AccountButton, rest, 10))
        }
        ("panelSubtextContainer_", None)
            if rest.last().is_some_and(|s| {
                parse_attr_class_seg(s)
                    .is_some_and(|a| a.prefix == "accountPopoutButtonWrapper_")
            }) =>
        {
            Some((Panel::AccountSubtext, &rest[..rest.len() - 1], 20))
        }
        ("iconWrapper_", None)
            if seg.has_arg.is_none()
                && seg.not_arg.is_none_or(|n| n.eq_ignore_ascii_case(":hover"))
                && rest.last().is_some_and(|s| {
                    parse_attr_class_seg(s).is_some_and(|a| a.prefix == "toolbar_")
                }) =>
        {
            Some((Panel::Icon(IconBox::HeaderBar, IconPart::Box), rest, 20))
        }
        _ => None,
    }
}

/// The main-window panels a selector list styles (`layout::Panel`), each with its specificity: a selector counts when
/// its last compound names a known panel or message edge and everything before it is a root scope or known structural
/// layout ancestor of that panel.
fn match_panel_selectors(selector_list: &str, base_theme: Theme) -> Vec<(Panel, u16)> {
    let mut out: Vec<(Panel, u16)> = Vec::new();
    for raw_sel in selector_branches(selector_list) {
        let segments = split_selector_segments(&raw_sel);
        for (panel, specificity) in channel_row_panels(&segments, base_theme) {
            match out.iter_mut().find(|(p, _)| *p == panel) {
                Some(entry) => entry.1 = entry.1.max(specificity),
                None => out.push((panel, specificity)),
            }
        }
        if let Some(found) = timestamp_panels(&segments, base_theme) {
            for (panel, specificity) in found {
                match out.iter_mut().find(|(p, _)| *p == panel) {
                    Some(entry) => entry.1 = entry.1.max(specificity),
                    None => out.push((panel, specificity)),
                }
            }
            continue;
        }
        let (mut panel, scopes, mut specificity) =
            if let Some((panel, count)) = interaction_selector(&segments) {
                (
                    panel,
                    &segments[..segments.len() - count],
                    10u16 * count as u16,
                )
            } else if let Some((panel, count, specificity)) = icon_selector(&segments) {
                (panel, &segments[..segments.len() - count], specificity)
            } else if let Some((panel, scopes, specificity)) = attr_panel_selector(&segments) {
                (panel, scopes, specificity)
            } else {
                let Some((last, scopes)) = segments.split_last() else {
                    continue;
                };
                match *last {
                    ".themed_ybUK7Z" | ".container_ybUK7Z" => (Panel::HeaderBarWeak, scopes, 10u16),
                    _ => {
                        let Some(panel) = last.strip_prefix('.').and_then(panel_of_class) else {
                            continue;
                        };
                        (panel, scopes, if panel == Panel::HeaderBar { 20 } else { 10 })
                    }
                }
            };
        let mut scoped = true;
        let mut scope_specificity = 0u16;
        for seg in scopes {
            if let Some(m) = match_single_selector(seg, base_theme) {
                scope_specificity = scope_specificity.saturating_add(m.specificity);
            } else if is_structural_ancestor(panel, seg) {
                scope_specificity = scope_specificity.saturating_add(10);
            } else {
                scoped = false;
                break;
            }
        }
        if !scoped {
            continue;
        }
        // Official fills the bar with `.theme-dark .themed_ybUK7Z` (436803), two classes' worth: a class, attribute,
        // id or `:root` in front of a lone header bar class makes up the second, `html` and `body` do not.
        if panel == Panel::HeaderBarWeak && scope_specificity >= 5 {
            panel = Panel::HeaderBar;
        }
        specificity = specificity.saturating_add(scope_specificity);
        let unread = (panel == Panel::DateLabel).then_some(Panel::DateLabelUnread);
        for panel in std::iter::once(panel).chain(unread) {
            match out.iter_mut().find(|(p, _)| *p == panel) {
                Some(entry) => entry.1 = entry.1.max(specificity),
                None => out.push((panel, specificity)),
            }
        }
    }
    out
}

/// A rule for a channel's row or the link in it: `.containerDefault_Wx6SnQ.selected_Wx6SnQ .wrapper_TNyK-N`,
/// `.wrapper_TNyK-N:hover .link_TNyK-N`, `.modeSelected_TNyK-N .link_TNyK-N::before`. One for the row at rest reaches
/// the hovered and the selected row as well; a hovered selected row looks like a selected one.
fn channel_row_panels(segments: &[&str], base_theme: Theme) -> Vec<(Panel, u16)> {
    let (mut scopes, mut specificity, mut hovered, mut selected) = (segments, 0u16, false, false);
    let mut link = None;
    if let Some((last, above)) = scopes.split_last()
        && let Some(state) = last.strip_prefix(".link_TNyK-N")
    {
        specificity += match state {
            "" => 10,
            ":hover" => 20,
            "::before" | ":before" => 11,
            _ => return Vec::new(),
        };
        hovered = state == ":hover";
        link = Some(state.ends_with("before"));
        scopes = above;
    }
    let mut boxes = [
        ["wrapper_TNyK-N", "modeSelected_TNyK-N"],
        ["containerDefault_Wx6SnQ", "selected_Wx6SnQ"],
    ]
    .into_iter()
    .map(|names| {
        let Some((last, above)) = scopes.split_last() else {
            return false;
        };
        let (classes, hover) = last.strip_suffix(":hover").map_or((*last, false), |classes| (classes, true));
        let Some(classes) = classes.strip_prefix('.') else {
            return false;
        };
        if !classes.split('.').all(|class| names.contains(&class)) {
            return false;
        }
        hovered |= hover;
        selected |= classes.split('.').any(|class| class == names[1]);
        specificity += 10 * (classes.split('.').count() as u16 + u16::from(hover));
        scopes = above;
        true
    });
    let row = boxes.next() == Some(true);
    boxes.next();
    drop(boxes);
    if link.is_none() && !row || hovered && selected {
        return Vec::new();
    }
    for seg in scopes {
        specificity = specificity.saturating_add(match *seg {
            ".sidebar_pog62O" | ".sidebarList_pog62O" => 10,
            seg => match match_single_selector(seg, base_theme) {
                Some(scope) => scope.specificity,
                None => return Vec::new(),
            },
        });
    }
    if link == Some(true) {
        return if selected { vec![(Panel::ChannelLinkMark, specificity)] } else { Vec::new() };
    }
    let states: &[RowState] = match (hovered, selected) {
        (true, _) => &[RowState::Hover],
        (_, true) => &[RowState::Selected],
        _ => &[RowState::Rest, RowState::Hover, RowState::Selected],
    };
    let panel = |state| if link.is_some() { Panel::ChannelLink(state) } else { Panel::ChannelRow(state) };
    states.iter().map(|state| (panel(*state), specificity)).collect()
}

/// A rule for a message's timestamp. Official colours the header's with two classes (`.cozy_2i8Bfm
/// .timestamp_2i8Bfm`) and the time a grouped message shows on hover with three (`.cozy_2i8Bfm
/// .timestamp_2i8Bfm.alt_2i8Bfm`, 738015); a theme's rule comes later, so it reaches each when it is at least as
/// specific, else only with `!important` (the weak panels). A compact message's time takes the same rules
/// (`.compact_2i8Bfm .timestamp_2i8Bfm`). `time` is the element inside the timestamp, so its rule needs no more than to
/// match. The panels and the rule's specificity, or `None` when the selector is not a timestamp in a message.
fn timestamp_panels(segments: &[&str], base_theme: Theme) -> Option<Vec<(Panel, u16)>> {
    const MESSAGE: &[&str] = &[
        ".cozy_2i8Bfm",
        ".wrapper_2i8Bfm",
        ".wrapper_2i8Bfm.cozy_2i8Bfm",
        ".cozy_2i8Bfm.wrapper_2i8Bfm",
        ".contents_2i8Bfm",
        ".header_2i8Bfm",
        ".message_SY_P2T",
        ".messageListItem_SY_P2T",
    ];
    const COMPACT: &[&str] = &[
        ".compact_2i8Bfm",
        ".wrapper_2i8Bfm.compact_2i8Bfm",
        ".compact_2i8Bfm.wrapper_2i8Bfm",
    ];
    let (&last, ancestors) = segments.split_last()?;
    // `[class*="timestamp_"]:not([class*="markup_"] *)`: all but the times written in a message.
    let last = match last.split_once(":not(") {
        Some((base, not)) if not.contains("markup_") || not.contains("messageContent_") => base,
        _ => last,
    };
    let element = last == "time";
    let alt_only = match last {
        "time" | ".timestamp_2i8Bfm" => false,
        ".timestamp_2i8Bfm.alt_2i8Bfm" | ".alt_2i8Bfm.timestamp_2i8Bfm" => true,
        _ if timestamp_attribute(last) => false,
        _ => return None,
    };
    let is_item = |seg: &str| seg.starts_with("li[id^=") && seg.contains("chat-messages-") && seg.ends_with(']');
    if let [scopes @ .., item] = ancestors
        && let Some(item) = item.strip_suffix(":hover")
        && (is_item(item) || MESSAGE.contains(&item))
        && scopes.iter().all(|seg| match_single_selector(seg, base_theme).is_some())
    {
        return Some(vec![(Panel::TimestampHovered, 0)]);
    }
    let compact_only = ancestors.iter().any(|seg| COMPACT.contains(seg));
    let cozy_only = ancestors.iter().any(|seg| seg.contains(".cozy_2i8Bfm"));
    let ancestors: Vec<&str> = ancestors
        .iter()
        .copied()
        .filter(|seg| !COMPACT.contains(seg))
        .collect();
    if ancestors
        .iter()
        .any(|seg| {
            !MESSAGE.contains(seg) && !is_item(seg) && match_single_selector(seg, base_theme).is_none()
        })
    {
        return None;
    }
    let (mut ids, mut classes) = (0u16, 0u16);
    for seg in segments {
        let bytes = seg.as_bytes();
        for (i, &b) in bytes.iter().enumerate() {
            match b {
                b'#' => ids = ids.saturating_add(1),
                b'.' | b'[' => classes = classes.saturating_add(1),
                // A pseudo-class such as `:root` or `:hover`; a pseudo-element's `::` adds nothing.
                b':' if bytes.get(i + 1) != Some(&b':') && (i == 0 || bytes[i - 1] != b':') => {
                    classes = classes.saturating_add(1);
                }
                _ => {}
            }
        }
    }
    let specificity = ids.saturating_mul(100).saturating_add(classes.saturating_mul(10));
    let strong = |official: u16| element || ids > 0 || classes >= official;
    let mut out = Vec::new();
    if !alt_only && !compact_only {
        out.push((if strong(2) { Panel::Timestamp } else { Panel::TimestampWeak }, specificity));
    }
    if !compact_only {
        out.push((if strong(3) { Panel::TimestampAlt } else { Panel::TimestampAltWeak }, specificity));
    }
    if !alt_only && !cozy_only {
        let panel = if strong(2) { Panel::TimestampCompact } else { Panel::TimestampCompactWeak };
        out.push((panel, specificity));
    }
    (!out.is_empty()).then_some(out)
}

/// `[class^="timestamp_"]`, `[class*="timestamp"]` or `[class*="timestamp_"]`, in any quotes, on a `span` or not.
fn timestamp_attribute(seg: &str) -> bool {
    let seg = seg.strip_prefix("span").unwrap_or(seg);
    let Some(inner) = seg.strip_prefix("[class").and_then(|rest| rest.strip_suffix(']')) else {
        return false;
    };
    let Some(value) = inner.strip_prefix("^=").or_else(|| inner.strip_prefix("*=")) else {
        return false;
    };
    let value = value.trim_matches(['"', '\'']);
    matches!(value, "timestamp" | "timestamp_" | "timestamp_2i8Bfm")
}

/// `<box> svg`, `<box> path` or `<box> svg path`, the box one of [`icon_box_of_class`] or the account panel's
/// `button.button_Y-8oZW .lottieIcon_69Onuk`, or a box that passes its own `color` down (`IconTints::box_color`): the
/// icon panel, how many trailing segments it takes and their specificity.
fn icon_selector(segments: &[&str]) -> Option<(Panel, usize, u16)> {
    let (&last, mut rest) = segments.split_last()?;
    // A bare `.button_Y-8oZW` loses to official's `button.button_Y-8oZW` (718878); a scope before it makes up for that.
    let own = match last {
        ".clickable_fErCLM" => Some((IconBox::TitleBarButton, 10)),
        ".button_hfM7yP" => Some((IconBox::ComposerButton, 10)),
        "button.button_Y-8oZW" | "span.button_Y-8oZW" => Some((IconBox::AccountButton, 11)),
        ".button_Y-8oZW" if !rest.is_empty() => Some((IconBox::AccountButton, 10)),
        _ => None,
    };
    if let Some((icon_box, specificity)) = own {
        return Some((Panel::Icon(icon_box, IconPart::Box), 1, specificity));
    }
    let part = match last {
        "svg" => IconPart::Svg,
        "path" => IconPart::Path,
        _ => return None,
    };
    let (mut count, mut specificity) = (1usize, 1u16);
    if part == IconPart::Path
        && let Some((&"svg", before)) = rest.split_last()
    {
        rest = before;
        count += 1;
        specificity += 1;
    }
    let (&container, before) = rest.split_last()?;
    let class = container.strip_prefix('.')?;
    if let Some(icon_box) = icon_box_of_class(class) {
        return Some((Panel::Icon(icon_box, part), count + 1, specificity + 10));
    }
    if class == "lottieIcon_69Onuk" {
        let button = match before.last() {
            Some(&"button.button_Y-8oZW") => 11,
            Some(&".button_Y-8oZW") => 10,
            _ => return None,
        };
        return Some((Panel::Icon(IconBox::AccountButton, part), count + 2, specificity + 10 + button));
    }
    None
}

/// The properties that paint a box under the panels, or decide whether one a theme makes covers the window there.
const BOX_PROPS: [&str; 18] = [
    "background",
    "background-image",
    "background-color",
    "box-shadow",
    "backdrop-filter",
    "-webkit-backdrop-filter",
    "opacity",
    "content",
    "display",
    "position",
    "inset",
    "top",
    "right",
    "bottom",
    "left",
    "width",
    "height",
    "z-index",
];

/// The boxes under the panels a rule styles that `match_selector_scope` does not know: `.layers_QbT-Jy`, the base
/// layer, and the `::before` and `::after` of any (`body:has(#app-mount)::before`, `#app-mount .bg_Fd0FEH::before`).
fn match_sheets(selector_list: &str, base_theme: Theme) -> Vec<(BgBox, u16)> {
    let names = |words: &[&str]| words.iter().any(|word| selector_list.contains(word));
    if !names(&["layer_", "layers_", "Layer_"])
        && !(names(&["before", "after"]) && names(&["app_", "appMount", "app-mount", "bg_", "body"]))
    {
        return Vec::new();
    }
    let mut out: Vec<(BgBox, u16)> = Vec::new();
    for branch in selector_branches(selector_list) {
        let branch = branch.trim();
        let (host, part) = [("before", BoxPart::Before), ("after", BoxPart::After)]
            .into_iter()
            .find_map(|(name, part)| Some((branch.strip_suffix(name)?.strip_suffix(':')?, part)))
            .map_or((branch, BoxPart::Itself), |(host, part)| (host.strip_suffix(':').unwrap_or(host), part));
        // A layer beside another one is not the main window's.
        if host.is_empty() || host.contains(['~', '+']) {
            continue;
        }
        // `body` always holds `#app-mount`; `:has()` counts as its argument, an id.
        let (host, has) = host.strip_suffix(":has(#app-mount)").map_or((host, 0), |host| (host, 100));
        let segments: Vec<&str> =
            host.split(|c: char| c.is_ascii_whitespace() || c == '>').filter(|seg| !seg.is_empty()).collect();
        let Some((&last, scopes)) = segments.split_last() else {
            continue;
        };
        let (layer, own) = match layer_of_compound(last) {
            Some(found) => found,
            None if part == BoxPart::Itself => continue,
            None => {
                let Some(found) = match_single_selector(last, base_theme) else {
                    continue;
                };
                let Some(layer) = BgLayer::ALL.into_iter().find(|layer| found.bg_layers == layer.bit()) else {
                    continue;
                };
                if layer == BgLayer::Body && !last.starts_with("body") {
                    continue;
                }
                (layer, found.specificity)
            }
        };
        let above = scopes.iter().try_fold(0u16, |sum, seg| {
            let one = match layer_of_compound(seg) {
                Some((_, specificity)) => specificity,
                None if matches!(*seg, ".notAppAsidePanel_YRXZu0" | ".appAsidePanelWrapper_YRXZu0") => 10,
                None => match_single_selector(seg, base_theme)?.specificity,
            };
            Some(sum.saturating_add(one))
        });
        let Some(above) = above else {
            continue;
        };
        let specificity = own.saturating_add(above).saturating_add(has + u16::from(part != BoxPart::Itself));
        match out.iter_mut().find(|(of, _)| *of == (layer, part)) {
            Some((_, strongest)) => *strongest = (*strongest).max(specificity),
            None => out.push(((layer, part), specificity)),
        }
    }
    out
}

/// The box a compound of nothing but classes of `.layers_QbT-Jy` or of the base layer names, and its specificity.
fn layer_of_compound(compound: &str) -> Option<(BgLayer, u16)> {
    let classes = compound.strip_prefix('.')?;
    let layer = match classes.split('.').next()? {
        "layers_QbT-Jy" | "layers_Fd0FEH" => BgLayer::Layers,
        "layer_Fd0FEH" | "baseLayer_Fd0FEH" => BgLayer::BaseLayer,
        _ => return None,
    };
    let mut specificity = 0;
    for class in classes.split('.') {
        let same = match class {
            "layers_QbT-Jy" | "layers_Fd0FEH" => layer == BgLayer::Layers,
            "layer_Fd0FEH" | "baseLayer_Fd0FEH" => layer == BgLayer::BaseLayer,
            _ => false,
        };
        if !same {
            return None;
        }
        specificity += 10;
    }
    Some((layer, specificity))
}

fn push_sheet_decls(
    sheets: &[(BgBox, u16)],
    decls: &[ParsedDecl],
    state: &mut CollectState,
    active_container: &mut Option<&mut ContainerBlock>,
) {
    if sheets.is_empty() {
        return;
    }
    for (name, value, important) in decls {
        if !BOX_PROPS.contains(&name.as_str()) {
            continue;
        }
        state.order_seq += 1;
        for &(of, specificity) in sheets {
            // Official clears the base layer with `.layer_Fd0FEH.baseLayer_Fd0FEH` (555956), two classes.
            if of == (BgLayer::BaseLayer, BoxPart::Itself) && specificity < 20 && !important {
                continue;
            }
            let d = BgDecl {
                of,
                decl: RawDecl {
                    scope: VariableScope::Root,
                    name: name.clone(),
                    value: value.clone(),
                    important: *important,
                    specificity,
                    order: state.order_seq,
                },
            };
            if let Some(cb) = active_container {
                cb.bg_decls.push(d);
            } else {
                state.bg_decls.push(d);
            }
        }
    }
}

fn match_single_selector(sel: &str, base_theme: Theme) -> Option<ScopeMatch> {
    let mut found = match_compounds(sel, base_theme)?;
    // What `:where()` holds adds no specificity, a list nested in it included: take off what the contents of each
    // outermost `:where()` weigh. The groups don't overlap, so this reads `sel` once.
    let lower = sel.to_ascii_lowercase();
    let mut from = 0;
    while let Some(open) = lower[from..].find(":where(").map(|i| from + i + ":where".len()) {
        let Some(close) = find_matching_paren(&sel[open..]).map(|i| i + open) else {
            break;
        };
        if let Some(inner) = match_compounds(&sel[open + 1..close], base_theme) {
            found.specificity = found.specificity.saturating_sub(inner.specificity);
        }
        from = close;
    }
    Some(found)
}

/// Matches each compound of `sel` against the root scope, reading through `:is()` and `:where()` as if they were
/// not there, and adds up the specificity of all of it.
fn match_compounds(sel: &str, base_theme: Theme) -> Option<ScopeMatch> {
    if sel.is_empty() {
        return None;
    }
    let is_light = base_theme == Theme::Light;
    let is_dark_family = !is_light;

    // Strip `:where(...)` / `:is(...)` wrapper when single-level (but keep `:not(...)` intact for compound check!)
    let normalized = sel.replace(":where(", " ").replace(":is(", " ");

    // Reject selectors targeting specific inner Discord components (those are structural DOM rules, not root tokens)
    let segments: Vec<&str> = normalized
        .split(|c: char| c.is_ascii_whitespace() || c == '>' || c == '+' || c == '~')
        .filter(|s| !s.is_empty() && *s != ")")
        .collect();
    if segments.is_empty() {
        return None;
    }

    let mut scope = VariableScope::Root;
    let mut specificity: u16 = 0;
    let mut allow_bg = false;
    // The last background box the selector names is the one it styles.
    let mut bg_layer = None;
    let mut allow_font = false;
    let mut allow_universal_radius = false;
    let mut excludes_avatars = false;
    let mut saw_root_or_theme = false;

    for seg in segments {
        let mut s = seg.to_ascii_lowercase();
        // Drop the trailing `)`s that close a list opened before this segment.
        let unopened = s.matches(')').count().saturating_sub(s.matches('(').count());
        let trailing = s.len() - s.trim_end_matches(')').len();
        s.truncate(s.len() - unopened.min(trailing));
        // Split compound selector like `body.theme-dark:not(.custom-user-profile-theme)` into pieces
        let mut cursor = s.as_str();
        let mut seg_has_universal = false;
        let mut seg_is_pseudo = false;
        while !cursor.is_empty() {
            if let Some(rest) = cursor.strip_prefix(":not(") {
                let close = find_matching_paren(&cursor[4..])
                    .map(|c| c - 1)
                    .unwrap_or(rest.len());
                let arg = rest[..close].trim();
                if arg == ".theme-light" && is_light {
                    return None;
                }
                if arg == ".theme-dark" && is_dark_family {
                    return None;
                }
                if (arg == ".platform-win" && cfg!(target_os = "windows"))
                    || (arg == ".platform-osx" && cfg!(target_os = "macos"))
                    || (arg == ".platform-linux" && cfg!(target_os = "linux"))
                {
                    return None;
                }
                if arg.contains(".wrapper_xpiuhy")
                    || arg.contains(".avatar_2i8bfm")
                    || arg.contains(".container_pfdcf-")
                    || arg.contains(".replyavatar_2i8bfm")
                {
                    excludes_avatars = true;
                }
                if arg.starts_with('.') {
                    specificity = specificity.saturating_add(10);
                }
                // `.theme-dark:not(.custom-user-profile-theme)` matches the main app!
                cursor = rest.get(close + 1..).unwrap_or("");
                continue;
            }
            if let Some(rest) = cursor.strip_prefix(":root") {
                saw_root_or_theme = true;
                specificity = specificity.saturating_add(10);
                cursor = rest;
                continue;
            }
            if let Some(rest) = cursor.strip_prefix("html") {
                saw_root_or_theme = true;
                bg_layer = Some(BgLayer::Body);
                specificity = specificity.saturating_add(1);
                cursor = rest;
                continue;
            }
            if let Some(rest) = cursor.strip_prefix("body") {
                scope = scope.max(VariableScope::Body);
                saw_root_or_theme = true;
                allow_bg = true;
                bg_layer = Some(BgLayer::Body);
                allow_font = true;
                specificity = specificity.saturating_add(2);
                cursor = rest;
                continue;
            }
            if let Some(rest) = cursor.strip_prefix('*') {
                saw_root_or_theme = true;
                scope = scope.max(VariableScope::Universal);
                seg_has_universal = true;
                cursor = rest;
                continue;
            }
            if let Some(rest) = cursor.strip_prefix("#app-mount") {
                scope = scope.max(VariableScope::App);
                saw_root_or_theme = true;
                allow_bg = true;
                bg_layer = Some(BgLayer::AppMount);
                specificity = specificity.saturating_add(100);
                cursor = rest;
                continue;
            }
            if cursor.starts_with('.') {
                let end = cursor[1..]
                    .find(['.', '#', ':', '['])
                    .map_or(cursor.len(), |i| i + 1);
                let cls = &cursor[1..end];
                cursor = &cursor[end..];
                match cls {
                    "theme-dark" => {
                        if !is_dark_family {
                            return None;
                        }
                        saw_root_or_theme = true;
                        specificity = specificity.saturating_add(20);
                    }
                    "theme-darker" => {
                        if base_theme != Theme::Darker {
                            return None;
                        }
                        saw_root_or_theme = true;
                        specificity = specificity.saturating_add(25);
                    }
                    "theme-midnight" | "theme-amoled" | "theme-onyx" => {
                        if base_theme != Theme::Midnight {
                            return None;
                        }
                        saw_root_or_theme = true;
                        specificity = specificity.saturating_add(25);
                    }
                    "theme-light" => {
                        if !is_light {
                            return None;
                        }
                        saw_root_or_theme = true;
                        specificity = specificity.saturating_add(20);
                    }
                    "platform-win" => {
                        if !cfg!(target_os = "windows") {
                            return None;
                        }
                        saw_root_or_theme = true;
                        specificity = specificity.saturating_add(12);
                    }
                    "platform-osx" => {
                        if !cfg!(target_os = "macos") {
                            return None;
                        }
                        saw_root_or_theme = true;
                        specificity = specificity.saturating_add(12);
                    }
                    "platform-linux" => {
                        if !cfg!(target_os = "linux") {
                            return None;
                        }
                        saw_root_or_theme = true;
                        specificity = specificity.saturating_add(12);
                    }
                    "visual-refresh" | "custom-theme-background" | "app-focused" | "full-motion"
                    | "density-default" | "density-cozy" | "density-compact" => {
                        saw_root_or_theme = true;
                        specificity = specificity.saturating_add(12);
                    }
                    // The pinned build's own classes; `old_names` has put them in place of the older ones by now.
                    "appmount_gekntr" | "app_yrxzu0" | "app_qbt-jy" | "bg_fd0feh" | "app" => {
                        saw_root_or_theme = true;
                        allow_bg = true;
                        bg_layer = Some(match cls {
                            "appmount_gekntr" => BgLayer::AppMount,
                            "app_yrxzu0" => BgLayer::AppWrap,
                            "bg_fd0feh" => BgLayer::Bg,
                            _ => BgLayer::App,
                        });
                        specificity = specificity.saturating_add(15);
                    }
                    _ => return None,
                }
                continue;
            }
            if cursor.starts_with('[') {
                let end = cursor.find(']').map_or(cursor.len(), |i| i + 1);
                let attr = &cursor[..end];
                cursor = &cursor[end..];
                if attr.contains("appmount")
                    || attr.contains("class*=\"bg_\"")
                    || attr.contains("class*='bg_'")
                    || attr.contains("class*=\"app_\"")
                    || attr.contains("class*='app_'")
                {
                    saw_root_or_theme = true;
                    allow_bg = true;
                    bg_layer = Some(if attr.contains("appmount") {
                        BgLayer::AppMount
                    } else if attr.contains("bg_") {
                        BgLayer::Bg
                    } else {
                        BgLayer::App
                    });
                    specificity = specificity.saturating_add(15);
                } else if attr.contains("theme-dark") {
                    if !is_dark_family {
                        return None;
                    }
                    saw_root_or_theme = true;
                    specificity = specificity.saturating_add(20);
                } else if attr.contains("theme-light") {
                    if !is_light {
                        return None;
                    }
                    saw_root_or_theme = true;
                    specificity = specificity.saturating_add(20);
                } else if attr.contains("lang") || attr.contains("data-") {
                    saw_root_or_theme = true;
                    specificity = specificity.saturating_add(5);
                } else {
                    return None;
                }
                continue;
            }
            if let Some(rest) = cursor
                .strip_prefix("::before")
                .or_else(|| cursor.strip_prefix("::after"))
                .or_else(|| cursor.strip_prefix(":before"))
                .or_else(|| cursor.strip_prefix(":after"))
            {
                if seg_has_universal {
                    seg_is_pseudo = true;
                    cursor = rest;
                    continue;
                }
                return None;
            }
            if cursor.starts_with(':') {
                // Unknown pseudo-class like `:hover` -> not a root token scope
                return None;
            }
            return None;
        }
        if seg_has_universal && !seg_is_pseudo {
            allow_universal_radius = true;
        }
    }

    saw_root_or_theme.then_some(ScopeMatch {
        target: scope,
        specificity,
        allow_bg,
        bg_layers: bg_layer.map_or(0, BgLayer::bit),
        allow_font,
        allow_universal_radius,
        excludes_avatars,
    })
}

fn media_matches(prelude: &str, base_theme: Theme) -> bool {
    let lower = prelude.to_ascii_lowercase();
    if lower.contains("print") && !lower.contains("screen") {
        return false;
    }
    if lower.contains("prefers-color-scheme") {
        if lower.contains("light") {
            return base_theme == Theme::Light;
        }
        if lower.contains("dark") {
            return base_theme != Theme::Light;
        }
    }
    true
}

/// Parses `@container style(--colors: on)`, `@container not style(--colors: off)`,
/// and compound `@container body style(--a: off) and style(--b: on)`.
fn parse_container_style_conds(prelude: &str) -> Option<Vec<ContainerCond>> {
    let trimmed = prelude.trim();
    let mut conds = Vec::new();
    let mut rest = trimmed;
    loop {
        let lower = rest.to_ascii_lowercase();
        let Some(idx) = lower.find("style(") else {
            break;
        };
        let prefix = lower[..idx].trim();
        let negated = prefix
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
            .any(|tok| tok == "not");
        let after = &rest[idx + "style(".len()..];
        let close = find_matching_paren(&rest[idx + "style".len()..])? - 1;
        let inside = after[..close].trim();
        let (var_part, val_part) = inside.split_once(':')?;
        let var_name = var_part.trim();
        if !var_name.starts_with("--") {
            return None;
        }
        conds.push(ContainerCond {
            negated,
            var_name: var_name.to_owned(),
            expected: val_part.trim().to_owned(),
        });
        rest = after.get(close + 1..).unwrap_or("");
    }
    (!conds.is_empty()).then_some(conds)
}

fn eval_container_conds(conds: &[ContainerCond], vars: &HashMap<String, String>) -> bool {
    conds.iter().all(|cond| {
        let actual = vars.get(&cond.var_name).map(|s| s.trim()).unwrap_or("");
        let matched = actual.eq_ignore_ascii_case(cond.expected.trim());
        if cond.negated { !matched } else { matched }
    })
}

fn resolve_universal_radius(
    decls: &[UniversalRadiusDecl],
    vars: &HashMap<String, String>,
    base_theme: Theme,
) -> Option<(f32, bool, bool)> {
    let mut best: Option<&UniversalRadiusDecl> = None;
    for item in decls {
        let wins = best.is_none_or(|prev| {
            (item.decl.important, item.decl.specificity, item.decl.order)
                >= (prev.decl.important, prev.decl.specificity, prev.decl.order)
        });
        if wins {
            best = Some(item);
        }
    }
    let item = best?;
    let expanded = expand_var_expr(
        &item.decl.value,
        vars,
        &mut HashMap::new(),
        &mut HashSet::new(),
        base_theme,
    );
    let first = split_top_level(expanded.trim(), ' ').first().copied()?;
    let value = eval_length(first)?;
    Some((value.max(0.), item.decl.important, item.excludes_avatars))
}

fn derive_panel_labels(
    decls: &[LabelDecl],
    vars: &HashMap<String, String>,
    base_theme: Theme,
) -> PanelLabels {
    if decls.is_empty() {
        return PanelLabels::default();
    }
    let mut best: HashMap<(PanelLabelSlot, bool, &str), &RawDecl> = HashMap::new();
    for item in decls {
        let key = (item.slot, item.hover, item.decl.name.as_str());
        let wins = best.get(&key).is_none_or(|prev| {
            (item.decl.important, item.decl.specificity, item.decl.order)
                >= (prev.important, prev.specificity, prev.order)
        });
        if wins {
            best.insert(key, &item.decl);
        }
    }
    let expanded: HashMap<(PanelLabelSlot, bool, String), String> = best
        .into_iter()
        .map(|((slot, hover, name), decl)| {
            let value = expand_var_expr(
                &decl.value,
                vars,
                &mut HashMap::new(),
                &mut HashSet::new(),
                base_theme,
            );
            ((slot, hover, name.to_owned()), value)
        })
        .collect();

    let mut out = PanelLabels::default();
    for slot in [
        PanelLabelSlot::Guilds,
        PanelLabelSlot::SidebarList,
        PanelLabelSlot::Panels,
        PanelLabelSlot::ChatHeader,
        PanelLabelSlot::Messages,
        PanelLabelSlot::Composer,
        PanelLabelSlot::Members,
        PanelLabelSlot::FriendsHeader,
        PanelLabelSlot::FriendsList,
        PanelLabelSlot::FriendsActivity,
        PanelLabelSlot::Call,
        PanelLabelSlot::SideChatHeader,
    ] {
        let get = |hover: bool, prop: &str| {
            expanded
                .get(&(slot, hover, prop.to_owned()))
                .map(String::as_str)
        };
        if get(false, "display").is_some_and(|v| v.trim().eq_ignore_ascii_case("none")) {
            continue;
        }
        let Some(text) = get(false, "content").and_then(parse_css_content) else {
            continue;
        };
        let color = get(false, "color").and_then(parse_color);
        let hover_color = get(true, "color").and_then(parse_color);
        let background = get(false, "background-color").and_then(parse_color);
        let font_size = get(false, "font-size")
            .and_then(eval_length)
            .unwrap_or(14.)
            .clamp(9., 24.);
        let font_weight = get(false, "font-weight").and_then(parse_font_weight);
        let top = get(false, "top")
            .and_then(eval_length)
            .unwrap_or(-10.)
            .clamp(-24., 24.);
        let left = get(false, "left")
            .and_then(eval_length)
            .map(|n| n.clamp(-24., 200.));
        let right = get(false, "right")
            .and_then(eval_length)
            .map(|n| n.clamp(-24., 200.));
        let padding_x = get(false, "padding-left")
            .or_else(|| get(false, "padding-right"))
            .and_then(eval_length)
            .unwrap_or(4.)
            .clamp(0., 16.);
        out.set(
            slot,
            PanelLabel {
                text,
                color,
                hover_color,
                background,
                font_size,
                font_weight,
                top,
                left: if left.is_none() && right.is_none() {
                    Some(8.)
                } else {
                    left
                },
                right,
                padding_x,
            },
        );
    }
    out
}

/// Orders `@font-face` subsets so Basic-Latin-covering faces precede non-Latin subsets
/// (`latin-ext`, `cyrillic`, `greek`, `vietnamese`), upright faces precede italic, and weights
/// closest to 400 come first. Non-Latin subsets are kept so DirectWrite can resolve both ASCII
/// (from the primary Basic Latin face) and other scripts (from their subset faces in the same
/// family).
fn order_font_faces(mut faces: Vec<FontFaceSpec>) -> Vec<FontFaceSpec> {
    faces.sort_by_key(|f| {
        (
            !f.covers_basic_latin,
            f.italic,
            f.weight.abs_diff(400),
            f.weight,
        )
    });
    faces
}

/// Returns true if a CSS `unicode-range` value intersects Basic Latin printable ASCII (`U+0020..=U+007E`).
pub(crate) fn unicode_range_covers_basic_latin(value: &str) -> bool {
    for part in value.split(',') {
        let token = part.trim();
        let Some(rest) = token
            .strip_prefix("U+")
            .or_else(|| token.strip_prefix("u+"))
        else {
            continue;
        };
        let (start, end) = if let Some((a, b)) = rest.split_once('-') {
            let Ok(lo) = u32::from_str_radix(a.trim(), 16) else {
                continue;
            };
            let Ok(hi) = u32::from_str_radix(b.trim(), 16) else {
                continue;
            };
            (lo, hi)
        } else if rest.contains('?') {
            let lo_str: String = rest.chars().map(|c| if c == '?' { '0' } else { c }).collect();
            let hi_str: String = rest.chars().map(|c| if c == '?' { 'F' } else { c }).collect();
            let (Ok(lo), Ok(hi)) = (
                u32::from_str_radix(&lo_str, 16),
                u32::from_str_radix(&hi_str, 16),
            ) else {
                continue;
            };
            (lo, hi)
        } else {
            let Ok(cp) = u32::from_str_radix(rest.trim(), 16) else {
                continue;
            };
            (cp, cp)
        };
        if start <= 0x007E && end >= 0x0020 {
            return true;
        }
    }
    false
}

/// Official colour tokens that read, through module 952007's declarations, a variable the theme sets on the root element
/// are worked out again from the theme's value: Dark Matter's `--blurple-36` gives `--icon-brand` on Darker. A token
/// the theme sets itself is kept, and a variable set on `body` or `#app-mount` changes nothing the root derives, as on
/// official, where `var()` is substituted on the element that declares the token.
fn derive_official_tokens(
    tokens: &mut HashMap<String, u32>,
    declared: &HashMap<String, String>,
    root: &HashMap<String, String>,
    base_theme: Theme,
) {
    if root.is_empty() {
        return;
    }
    fn reads_override(
        name: &'static str,
        root: &HashMap<String, String>,
        base_theme: Theme,
        known: &mut HashMap<&'static str, bool>,
    ) -> bool {
        if let Some(&hit) = known.get(name) {
            return hit;
        }
        // A cycle reads nothing new.
        known.insert(name, false);
        let Some(declaration) = base_theme.derivation(name) else {
            return false;
        };
        let hit = var_names(declaration)
            .any(|read| root.contains_key(read) || reads_override(read, root, base_theme, known));
        known.insert(name, hit);
        hit
    }
    let mut known = HashMap::new();
    let affected: Vec<(&'static str, &'static str)> = base_theme
        .derivations()
        .filter(|(name, _)| !declared.contains_key(*name))
        .filter(|(name, _)| reads_override(name, root, base_theme, &mut known))
        .collect();
    if affected.is_empty() {
        return;
    }
    // What the root element holds: the theme's root declarations, and official's for the tokens they change. Every
    // other variable falls back to the palette's value.
    let mut scope = root.clone();
    for (name, declaration) in &affected {
        scope
            .entry((*name).to_owned())
            .or_insert_with(|| (*declaration).to_owned());
    }
    let mut cache = HashMap::new();
    for (name, _) in affected {
        let value = resolve_var_key(name, &scope, &mut cache, &mut HashSet::new(), base_theme, 0);
        if let Some(color) = parse_color(&value) {
            tokens.entry(name.to_owned()).or_insert(color);
        }
    }
}

/// The variables a value reads with `var(--name ...)`.
fn var_names(value: &str) -> impl Iterator<Item = &str> {
    value.match_indices("var(").filter_map(|(at, _)| {
        let rest = value[at + 4..].trim_start();
        let end = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
            .unwrap_or(rest.len());
        rest[..end].starts_with("--").then(|| &rest[..end])
    })
}

fn apply_decl_cascade(decls: &[RawDecl]) -> HashMap<String, String> {
    let mut best: HashMap<&str, &RawDecl> = HashMap::new();
    for d in decls {
        let replace = match best.get(d.name.as_str()) {
            None => true,
            Some(prev) => {
                (d.scope, d.important, d.specificity, d.order)
                    >= (prev.scope, prev.important, prev.specificity, prev.order)
            }
        };
        if replace {
            best.insert(d.name.as_str(), d);
        }
    }
    best.into_iter()
        .map(|(k, v)| (k.to_owned(), v.value.clone()))
        .collect()
}

fn resolve_all_vars(raw: &HashMap<String, String>, base_theme: Theme) -> HashMap<String, String> {
    let mut resolved = HashMap::with_capacity(raw.len());
    for key in raw.keys() {
        let mut visiting = HashSet::new();
        let val = resolve_var_key(key, raw, &mut resolved, &mut visiting, base_theme, 0);
        resolved.insert(key.clone(), val);
    }
    resolved
}

/// Each panel's winning box properties, `var()` expanded against the theme's global variables
/// plus any custom properties declared on the panel itself (or its originating element for
/// `::before` pseudo-elements).
fn panel_props(
    decls: &[PanelDecl],
    var_decls: &[PanelDecl],
    vars: &HashMap<String, String>,
    base_theme: Theme,
) -> HashMap<(Panel, String), String> {
    let mut best_vars: HashMap<(Panel, &str), &RawDecl> = HashMap::new();
    for PanelDecl { panel, decl } in var_decls {
        let key = (*panel, decl.name.as_str());
        let replace = best_vars.get(&key).is_none_or(|prev| {
            (decl.important, decl.specificity, decl.order)
                >= (prev.important, prev.specificity, prev.order)
        });
        if replace {
            best_vars.insert(key, decl);
        }
    }
    let mut scoped_vars: HashMap<Panel, HashMap<String, String>> = HashMap::new();
    for ((panel, name), decl) in best_vars {
        scoped_vars
            .entry(panel)
            .or_default()
            .insert(name.to_owned(), decl.value.clone());
    }

    let mut best: HashMap<(Panel, &str), &RawDecl> = HashMap::new();
    for PanelDecl { panel, decl } in decls {
        let key = (*panel, decl.name.as_str());
        let replace = best.get(&key).is_none_or(|prev| {
            (decl.important, decl.specificity, decl.order)
                >= (prev.important, prev.specificity, prev.order)
        });
        if replace {
            best.insert(key, decl);
        }
    }
    let parent_panel = |panel: Panel| match panel {
        Panel::ChatCard => Some(Panel::ChatContent),
        Panel::ComposerBackdrop => Some(Panel::Composer),
        _ => None,
    };
    best.into_iter()
        .map(|((panel, name), decl)| {
            let own = scoped_vars.get(&panel);
            let inherited = parent_panel(panel).and_then(|p| scoped_vars.get(&p));
            let value = if own.is_some() || inherited.is_some() {
                let mut merged = vars.clone();
                if let Some(p) = inherited {
                    for (k, v) in p {
                        merged.insert(k.clone(), v.clone());
                    }
                }
                if let Some(o) = own {
                    for (k, v) in o {
                        merged.insert(k.clone(), v.clone());
                    }
                }
                expand_var_expr(
                    &decl.value,
                    &merged,
                    &mut HashMap::new(),
                    &mut HashSet::new(),
                    base_theme,
                )
            } else {
                expand_var_expr(
                    &decl.value,
                    vars,
                    &mut HashMap::new(),
                    &mut HashSet::new(),
                    base_theme,
                )
            };
            ((panel, name.to_owned()), value)
        })
        .collect()
}

/// `key`'s value with its `var()`s expanded. `depth` counts the `var()`s and fallbacks being expanded around it.
fn resolve_var_key(
    key: &str,
    raw: &HashMap<String, String>,
    cache: &mut HashMap<String, String>,
    visiting: &mut HashSet<String>,
    base_theme: Theme,
    depth: usize,
) -> String {
    if let Some(hit) = cache.get(key) {
        return hit.clone();
    }
    if !visiting.insert(key.to_owned()) {
        return String::new();
    }
    let result = if let Some(val) = raw.get(key) {
        expand_vars_at(val, raw, cache, visiting, base_theme, depth)
    } else if let Some(packed) = base_theme.get(key) {
        format_packed_rgba(packed)
    } else if let Some(length) = discord_length_default(key) {
        length.to_owned()
    } else {
        String::new()
    };
    visiting.remove(key);
    cache.insert(key.to_owned(), result.clone());
    result
}

/// Expands all `var(--name[, fallback])` calls inside an expression string.
pub fn expand_var_expr(
    expr: &str,
    raw: &HashMap<String, String>,
    cache: &mut HashMap<String, String>,
    visiting: &mut HashSet<String>,
    base_theme: Theme,
) -> String {
    expand_vars_at(expr, raw, cache, visiting, base_theme, 0)
}

/// [`expand_var_expr`] inside `depth` other `var()`s and fallbacks. Past [`MAX_NESTING`] of them the value is empty,
/// as a missing variable's is, so a long chain can't run the stack out. A value over [`MAX_EXPANDED`] is empty too.
fn expand_vars_at(
    expr: &str,
    raw: &HashMap<String, String>,
    cache: &mut HashMap<String, String>,
    visiting: &mut HashSet<String>,
    base_theme: Theme,
    depth: usize,
) -> String {
    if depth >= MAX_NESTING {
        return String::new();
    }
    let mut out = String::with_capacity(expr.len());
    let bytes = expr.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if expr
            .get(i..i + 4)
            .is_some_and(|head| head.eq_ignore_ascii_case("var("))
            && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'-')
            && let Some(close_rel) = find_matching_paren(&expr[i + 3..])
        {
            let inner = &expr[i + 4..i + 3 + close_rel];
            let parts = split_top_level(inner, ',');
            let var_name = parts.first().copied().unwrap_or("").trim();
            let fallback = if parts.len() > 1 {
                Some(inner[inner.find(',').unwrap() + 1..].trim())
            } else {
                None
            };
            let replacement = if var_name.starts_with("--") {
                let val = resolve_var_key(var_name, raw, cache, visiting, base_theme, depth + 1);
                if !val.is_empty() {
                    val
                } else if let Some(fb) = fallback {
                    expand_vars_at(fb, raw, cache, visiting, base_theme, depth + 1)
                } else {
                    String::new()
                }
            } else {
                String::new()
            };
            if out.len() + replacement.len() > MAX_EXPANDED {
                return String::new();
            }
            out.push_str(&replacement);
            i += 3 + close_rel + 1;
            continue;
        }
        let ch = expr[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn find_matching_paren(s: &str) -> Option<usize> {
    let mut depth = 0i32;
    for (idx, ch) in s.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(idx);
                }
            }
            _ => {}
        }
    }
    None
}

fn format_packed_rgba(packed: u32) -> String {
    let r = (packed >> 24) & 0xff;
    let g = (packed >> 16) & 0xff;
    let b = (packed >> 8) & 0xff;
    let a = packed & 0xff;
    if a == 0xff {
        format!("#{r:02x}{g:02x}{b:02x}")
    } else {
        format!("rgba({r}, {g}, {b}, {:.3})", a as f32 / 255.0)
    }
}

fn parse_bare_rgb_triplet(s: &str) -> Option<u32> {
    let parts = split_top_level(s.trim(), ',');
    if parts.len() != 3 {
        return None;
    }
    let mut ch = [0u32; 3];
    for (idx, part) in parts.iter().enumerate() {
        let v = part.trim().parse::<f32>().ok()?;
        if !(0.0..=255.0).contains(&v) {
            return None;
        }
        ch[idx] = v.round() as u32;
    }
    Some((ch[0] << 24) | (ch[1] << 16) | (ch[2] << 8) | 0xff)
}

fn is_color_like_var(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    l.contains("color")
        || l.contains("brand")
        || l.contains("accent")
        || l.contains("background")
        || l.contains("bg-")
        || l.contains("text-")
        || l.contains("border")
}

/// Extracts URL string from `url("...")`, `url('...')`, `url(...)`, or bare `"..."`.
pub fn extract_css_url(input: &str) -> Option<String> {
    let s = input.trim();
    let lower = s.to_ascii_lowercase();
    if let Some(pos) = lower.find("url(") {
        let after = &s[pos + 4..];
        let close = after.find(')')?;
        let raw = after[..close].trim().trim_matches('"').trim_matches('\'').trim();
        return sanitize_url(raw);
    }
    if s.starts_with('"') || s.starts_with('\'') {
        let q = s.chars().next()?;
        let rest = &s[1..];
        let close = rest.find(q)?;
        return sanitize_url(rest[..close].trim());
    }
    None
}

/// The URL as the browser requests it: tabs and line breaks dropped, spaces percent-encoded (the URL parser's path
/// and query encode sets). `javascript:` is refused, and a `data:` URL is kept only when it is a base64 font or
/// raster image, the embedded assets the engine can use.
fn sanitize_url(raw: &str) -> Option<String> {
    if raw.is_empty() {
        return None;
    }
    let scheme = raw.get(..11).unwrap_or(raw).to_ascii_lowercase();
    if scheme.starts_with("javascript:") {
        return None;
    }
    if scheme.starts_with("data:") {
        return embedded_asset(raw).then(|| raw.to_owned());
    }
    let url: String = raw
        .chars()
        .filter(|c| !matches!(c, '\t' | '\n' | '\r'))
        .collect();
    Some(url.replace(' ', "%20"))
}

/// A base64 `data:` URL whose media type is a font or a raster image.
fn embedded_asset(url: &str) -> bool {
    let Some((meta, _)) = url.get(5..).and_then(|rest| rest.split_once(',')) else {
        return false;
    };
    let meta = meta.to_ascii_lowercase();
    let mut parts = meta.split(';').map(str::trim);
    let media = parts.next().unwrap_or_default();
    let font = media.starts_with("font/")
        || media.starts_with("application/font-")
        || media.starts_with("application/x-font-");
    let image = matches!(
        media,
        "image/png" | "image/jpeg" | "image/jpg" | "image/gif" | "image/webp"
    );
    (font || image) && parts.any(|part| part == "base64")
}

fn build_font_face(decls: &[(String, String, bool)]) -> Option<FontFaceSpec> {
    let mut family = None;
    let mut url = None;
    let mut weight = 400u16;
    let mut italic = false;
    let mut covers_basic_latin = true;

    for (name, val, _) in decls {
        match name.as_str() {
            "font-family" => {
                let cleaned = val.trim().trim_matches('"').trim_matches('\'').trim();
                if !cleaned.is_empty() {
                    family = Some(cleaned.to_owned());
                }
            }
            "src" => {
                // Prefer woff2, then ttf/otf, else first url(...)
                let mut chosen = None;
                for seg in split_top_level(val, ',') {
                    if let Some(u) = extract_css_url(seg) {
                        let low = seg.to_ascii_lowercase();
                        if low.contains("woff2") || u.to_ascii_lowercase().ends_with(".woff2") {
                            chosen = Some(u);
                            break;
                        }
                        if chosen.is_none() {
                            chosen = Some(u);
                        }
                    }
                }
                url = chosen;
            }
            "font-weight" => {
                if let Some(w) = parse_font_weight(val) {
                    weight = w;
                }
            }
            "font-style" => {
                italic = val.to_ascii_lowercase().contains("italic");
            }
            "unicode-range" => {
                covers_basic_latin = unicode_range_covers_basic_latin(val);
            }
            _ => {}
        }
    }

    Some(FontFaceSpec {
        family: family?,
        url: url?,
        weight,
        italic,
        covers_basic_latin,
    })
}

enum FontFamilyChoice {
    Custom(String),
    BuiltIn,
    Unspecified,
}

fn extract_ui_font(
    vars: &HashMap<String, String>,
    body_props: &HashMap<String, String>,
) -> Option<String> {
    for key in ["--font-primary", "--font", "--font-display", "--main-font"] {
        if let Some(raw) = vars.get(key) {
            match font_family_choice(raw) {
                FontFamilyChoice::Custom(fam) => return Some(fam),
                FontFamilyChoice::BuiltIn => return None,
                FontFamilyChoice::Unspecified => {}
            }
        }
    }
    body_props.get("font-family").and_then(|raw| {
        let expanded = expand_var_expr(
            raw,
            vars,
            &mut HashMap::new(),
            &mut HashSet::new(),
            Theme::Darker,
        );
        first_usable_font_family(&expanded)
    })
}

fn extract_code_font(vars: &HashMap<String, String>) -> Option<String> {
    for key in ["--font-code", "--code-font"] {
        if let Some(raw) = vars.get(key) {
            match font_family_choice(raw) {
                FontFamilyChoice::Custom(fam) => return Some(fam),
                FontFamilyChoice::BuiltIn => return None,
                FontFamilyChoice::Unspecified => {}
            }
        }
    }
    None
}

fn first_usable_font_family(list: &str) -> Option<String> {
    match font_family_choice(list) {
        FontFamilyChoice::Custom(fam) => Some(fam),
        FontFamilyChoice::BuiltIn | FontFamilyChoice::Unspecified => None,
    }
}

fn font_family_choice(list: &str) -> FontFamilyChoice {
    for part in split_top_level(list, ',') {
        let fam = part.trim().trim_matches('"').trim_matches('\'').trim();
        if fam.is_empty() || fam.contains("var(") {
            continue;
        }
        let low = fam.to_ascii_lowercase();
        // When Discord's built-in font appears before any custom family, the theme kept the default.
        if matches!(low.as_str(), "gg sans" | "gg mono" | "gg sans mono") {
            return FontFamilyChoice::BuiltIn;
        }
        if matches!(
            low.as_str(),
            "sans-serif"
                | "serif"
                | "monospace"
                | "system-ui"
                | "ui-sans-serif"
                | "ui-monospace"
                | "inherit"
                | "initial"
                | "unset"
                | "none"
                | "noto sans"
                | "helvetica neue"
                | "helvetica"
                | "arial"
        ) {
            continue;
        }
        return FontFamilyChoice::Custom(fam.to_owned());
    }
    FontFamilyChoice::Unspecified
}

/// Variables themes name their wallpaper with.
const WALLPAPER_VARS: [&str; 5] = [
    "--background-image",
    "--app-bg",
    "--wallpaper",
    "--bg-image",
    "--backdrop-image",
];

/// Whether `selector` names a class in a hash format the pinned build no longer uses (`base__01234`,
/// `card-2cd8Mz`) that `old_names` left as it is: what the rule styles is not known.
fn names_a_retired_class(selector: &str) -> bool {
    selector.split('.').skip(1).any(|rest| {
        let class: &str = rest
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
            .next()
            .unwrap_or("");
        let double = class.rsplit_once("__").is_some_and(|(name, hash)| {
            !name.is_empty() && hash.len() == 5 && hash.chars().all(|c| c.is_ascii_hexdigit())
        });
        let dashed = !class.contains('_')
            && class.rsplit_once('-').is_some_and(|(name, hash)| {
                !name.is_empty()
                    && hash.len() == 6
                    && hash.chars().all(|c| c.is_ascii_alphanumeric())
                    && hash.chars().any(|c| c.is_ascii_digit())
            });
        double || dashed
    })
}

/// Records the wallpaper variables a background declaration of a rule off the window's background boxes reads.
fn note_wallpaper_reads(selector: &str, decls: &[(String, String, bool)], state: &mut CollectState) {
    if names_a_retired_class(selector) {
        return;
    }
    for (name, value, _) in decls {
        if !matches!(name.as_str(), "background" | "background-image") {
            continue;
        }
        for key in WALLPAPER_VARS {
            if var_names(value).any(|read| read == key) {
                state.wallpaper_reads.insert(key.to_owned());
            }
        }
    }
}

/// A picture on a background box: a raster URL or a linear gradient.
fn background_picture(value: &str) -> Option<(Option<String>, Option<GradientSpec>)> {
    if let Some(url) = extract_css_url(value) {
        return Some((Some(url), None));
    }
    parse_linear_gradient(value).map(|gradient| (None, Some(gradient)))
}

/// What a `background` shorthand leaves as the box's colour: the colour it names, else transparent.
pub(crate) fn shorthand_fill(value: &str) -> u32 {
    if let Some(color) = parse_color(value) {
        return color;
    }
    split_ws_top_level(value)
        .into_iter()
        .filter(|part| {
            let lower = part.to_ascii_lowercase();
            !lower.contains("url(") && !lower.contains("gradient(")
        })
        .find_map(parse_color)
        .unwrap_or(0)
}

type Prio = (bool, u16, usize);

/// The cascaded values of the `BOX_PROPS` other than the background, by box.
struct BoxStyles(HashMap<(BgBox, &'static str), (Prio, String)>);

impl BoxStyles {
    fn new(bg_decls: &[BgDecl], vars: &HashMap<String, String>) -> Self {
        let mut styles = Self(HashMap::new());
        for BgDecl { of, decl } in bg_decls {
            let Some(&name) = BOX_PROPS.iter().find(|name| **name == decl.name && !name.starts_with("background"))
            else {
                continue;
            };
            let prio = (decl.important, decl.specificity, decl.order);
            let value = expand_var_expr(&decl.value, vars, &mut HashMap::new(), &mut HashSet::new(), Theme::Darker)
                .trim()
                .to_ascii_lowercase();
            if name == "inset" {
                let parts = split_ws_top_level(&value);
                let sides = match parts.as_slice() {
                    [all] => [all, all, all, all],
                    [block, inline] => [block, inline, block, inline],
                    [top, inline, bottom] => [top, inline, bottom, inline],
                    [top, right, bottom, left] => [top, right, bottom, left],
                    _ => continue,
                };
                for (side, value) in ["top", "right", "bottom", "left"].into_iter().zip(sides) {
                    styles.put(*of, side, value, prio);
                }
            } else {
                styles.put(*of, name.strip_prefix("-webkit-").unwrap_or(name), &value, prio);
            }
        }
        styles
    }

    fn put(&mut self, of: BgBox, name: &'static str, value: &str, prio: Prio) {
        if self.0.get(&(of, name)).is_none_or(|(prev, _)| prio >= *prev) {
            self.0.insert((of, name), (prio, value.to_owned()));
        }
    }

    fn get(&self, of: BgBox, name: &'static str) -> Option<&str> {
        self.0.get(&(of, name)).map(|(_, value)| value.as_str())
    }

    /// `z-index`, `auto` as 0.
    fn z(&self, of: BgBox) -> i64 {
        self.get(of, "z-index").and_then(|z| z.parse().ok()).unwrap_or(0)
    }

    /// Whether a box a theme makes covers the window: it has `content`, is not `display: none`, and is fixed or
    /// absolute against all four edges (or as wide and tall as the window from its top left). Some leave a frame of
    /// a few pixels round the panels (Frosted Glass), and `.bg_Fd0FEH` starts 22px above the window (555956).
    fn covers(&self, of: BgBox) -> bool {
        let near = |side: &'static str| {
            let most = if side == "top" { 46. } else { 24. };
            self.get(of, side).is_some_and(|value| {
                eval_numeric(value).is_some_and(|(n, percent)| if percent { n.abs() < 0.01 } else { n.abs() <= most })
            })
        };
        let full = |name: &'static str, unit: &str| self.get(of, name).is_some_and(|v| v == "100%" || v == unit);
        self.get(of, "content").is_some_and(|content| !matches!(content, "none" | "normal"))
            && self.get(of, "display") != Some("none")
            && matches!(self.get(of, "position"), Some("fixed" | "absolute"))
            && near("left")
            && (near("right") || full("width", "100vw"))
            && near("top")
            && (near("bottom") || full("height", "100vh"))
    }

    /// The boxes under the panels, bottom to top. `body`'s fill is the window's. None of the boxes makes a stacking
    /// context on official, so everything with a negative `z-index` comes next, and the rest in the order of the
    /// document: a `::before` over its box and under what the box holds. An `::after` is over what the box holds, the
    /// panels in all but `.bg_Fd0FEH`, unless it is moved under them.
    fn paint_order(&self) -> Vec<BgBox> {
        use BgLayer::{App, AppMount, AppWrap, BaseLayer, Bg, Body, Layers};
        use BoxPart::{After, Before, Itself};
        let shown = |of: &BgBox| of.1 == Itself || self.covers(*of);
        let mut below: Vec<BgBox> = [
            (Body, Before),
            (AppMount, Before),
            (App, Before),
            (Bg, Itself),
            (Bg, Before),
            (Bg, After),
            (Layers, Before),
            (BaseLayer, Before),
            (BaseLayer, After),
            (Layers, After),
            (App, After),
            (AppMount, After),
            (Body, After),
        ]
        .into_iter()
        .filter(|of| shown(of) && self.z(*of) < 0)
        .collect();
        below.sort_by_key(|of| self.z(*of));
        let mut order = vec![(Body, Itself)];
        order.append(&mut below);
        order.extend(
            [
                (Body, Before),
                (AppMount, Itself),
                (AppWrap, Itself),
                (AppMount, Before),
                (App, Itself),
                (App, Before),
                (Bg, Itself),
                (Bg, Before),
                (Bg, After),
                (Layers, Itself),
                (Layers, Before),
                (BaseLayer, Itself),
            ]
            .into_iter()
            .filter(|of| shown(of) && if of.1 == Itself { *of != (Bg, Itself) || self.z(*of) >= 0 } else { self.z(*of) == 0 }),
        );
        order
    }

    /// The colour an inset `box-shadow` with a spread that reaches the middle of the window lays over a box.
    fn flood(&self, of: BgBox) -> Option<u32> {
        split_top_level(self.get(of, "box-shadow")?, ',').into_iter().find_map(|shadow| {
            let parts = split_ws_top_level(shadow.trim());
            let lengths: Vec<&str> =
                parts.iter().copied().filter(|part| part.starts_with(|c: char| c.is_ascii_digit() || c == '-')).collect();
            let [x, y, blur, spread] = lengths.as_slice() else {
                return None;
            };
            let zero = |length: &&str| eval_numeric(length).is_some_and(|(n, _)| n.abs() < f32::EPSILON);
            let far = ["vmax", "vw", "vh"]
                .into_iter()
                .find_map(|unit| spread.strip_suffix(unit)?.parse::<f32>().ok())
                .is_some_and(|share| share >= 50.)
                || spread.strip_suffix("px").and_then(|n| n.parse::<f32>().ok()).is_some_and(|n| n >= 1000.);
            (parts.contains(&"inset") && zero(x) && zero(y) && zero(blur) && far)
                .then(|| parts.iter().find_map(|part| parse_color(part)))
                .flatten()
        })
    }

    /// The radius of the blur a box lays over what is under it.
    fn blur(&self, of: BgBox) -> f32 {
        self.get(of, "backdrop-filter")
            .and_then(|filter| crate::color::strip_func(filter.get(filter.find("blur(")?..)?, "blur"))
            .and_then(eval_numeric)
            .map_or(0., |(px, _)| px)
    }

    /// How opaque a box a theme makes, or `.bg_Fd0FEH`, is. The window's other boxes hold the panels and stay as they
    /// are.
    fn opacity(&self, of: BgBox) -> f32 {
        if of.1 == BoxPart::Itself && of.0 != BgLayer::Bg {
            return 1.;
        }
        self.get(of, "opacity")
            .and_then(eval_numeric)
            .map_or(1., |(n, percent)| if percent { n / 100. } else { n }.clamp(0., 1.))
    }
}

fn faded(color: u32, opacity: f32) -> u32 {
    (color & !0xff) | ((color & 0xff) as f32 * opacity).round() as u32
}

/// The one colour a gradient has when all its stops are the same.
fn flat(gradient: &GradientSpec) -> Option<u32> {
    let (first, _) = *gradient.stops.first()?;
    gradient.stops.iter().all(|(color, _)| *color == first).then_some(first)
}

fn named_blur(vars: &HashMap<String, String>) -> Option<f32> {
    ["--background-blur", "--bg-blur", "--backdrop-blur"]
        .into_iter()
        .find_map(|key| eval_numeric(vars.get(key)?).filter(|(_, percent)| !percent))
        .map(|(px, _)| px)
}

/// A colour, or how much black.
fn named_shading(vars: &HashMap<String, String>) -> Option<u32> {
    ["--background-shading", "--background-overlay", "--backdrop-overlay", "--bg-overlay"].into_iter().find_map(|key| {
        let value = vars.get(key)?;
        parse_color(value).or_else(|| {
            let (n, percent) = eval_numeric(value)?;
            Some((if percent { n / 100.0 } else { n }.clamp(0.0, 0.95) * 255.0).round() as u32)
        })
    })
}

fn extract_background(
    vars: &HashMap<String, String>,
    bg_decls: &[BgDecl],
    wallpaper_reads: &HashSet<String>,
    base_theme: Theme,
) -> ThemeBackground {
    let mut bg = ThemeBackground {
        opacity: 1.0,
        ..Default::default()
    };

    // 1. The boxes under the panels, each with its cascaded colour and picture (a `background` shorthand sets both,
    //    its colour transparent unless it names one). The topmost picture shows when every box above it lets the
    //    window through; a box official fills, and a theme leaves alone or fills opaque, hides what is under it:
    //    Dark Matter's `body` wallpaper stays under `.bg_Fd0FEH` there. What the boxes above the picture have of
    //    colour and blur lies over it; the picture's own box paints its colour under it.
    let styles = BoxStyles::new(bg_decls, vars);
    let order = styles.paint_order();
    let mut fills: HashMap<BgBox, (Prio, Option<u32>)> = HashMap::new();
    #[derive(Default)]
    struct Picture {
        url: Option<String>,
        gradient: Option<GradientSpec>,
        /// Gradients of one colour in front of the picture in the same declaration.
        sheet: u32,
    }
    let mut pictures: HashMap<BgBox, (Prio, Option<Picture>)> = HashMap::new();
    for BgDecl { of, decl } in bg_decls {
        if !matches!(decl.name.as_str(), "background" | "background-image" | "background-color") || !order.contains(of)
        {
            continue;
        }
        let expanded = expand_var_expr(
            &decl.value,
            vars,
            &mut HashMap::new(),
            &mut HashSet::new(),
            Theme::Darker,
        );
        let prio = (decl.important, decl.specificity, decl.order);
        let picture = || {
            background_picture(&expanded).map(|(url, gradient)| {
                let sheet = if url.is_some() {
                    split_top_level(&expanded, ',')
                        .into_iter()
                        .take_while(|layer| !layer.to_ascii_lowercase().contains("url("))
                        .filter_map(|layer| flat(&parse_linear_gradient(layer)?))
                        .fold(0, crate::color::over)
                } else {
                    0
                };
                Picture { url, gradient, sheet }
            })
        };
        let (fill, picture) = match decl.name.as_str() {
            // A `var()` that resolves to nothing leaves the initial transparent; a colour this parser cannot read
            // leaves the box as it was.
            "background-color" => match parse_color(&expanded) {
                Some(color) => (Some(Some(color)), None),
                None if expanded.trim().is_empty() => (Some(Some(0)), None),
                None => (None, None),
            },
            "background-image" => (None, Some(picture())),
            _ => (Some(Some(shorthand_fill(&expanded))), Some(picture())),
        };
        if let Some(fill) = fill
            && fills.get(of).is_none_or(|(prev, _)| prio >= *prev)
        {
            fills.insert(*of, (prio, fill));
        }
        if let Some(picture) = picture
            && pictures.get(of).is_none_or(|(prev, _)| prio >= *prev)
        {
            pictures.insert(*of, (prio, picture));
        }
    }
    let any_picture = pictures.values().any(|(_, picture)| picture.is_some());
    let (mut sheet, mut blur) = (0, 0f32);
    // A gradient that lets a picture under it through gives way to that picture.
    let mut veil: Option<(GradientSpec, u32, f32)> = None;
    let mut found = false;
    let mut opaque = None;
    for (at, of) in order.iter().enumerate().rev() {
        let opacity = styles.opacity(*of);
        if let Some(shadow) = styles.flood(*of) {
            sheet = crate::color::over(sheet, faded(shadow, opacity));
        }
        if let Some((_, Some(picture))) = pictures.get(of) {
            match &picture.gradient {
                Some(gradient) if gradient.stops.iter().any(|(color, _)| color & 0xff != 0xff) => {
                    veil.get_or_insert_with(|| (gradient.clone(), sheet, blur));
                    if let Some(color) = flat(gradient) {
                        sheet = crate::color::over(sheet, faded(color, opacity));
                    }
                }
                _ => {
                    bg.image_url = picture.url.clone();
                    bg.gradient = picture.gradient.clone();
                    sheet = crate::color::over(sheet, picture.sheet);
                    // A picture that lets the boxes under it through looks like one with their colour over it.
                    if opacity < 1. {
                        let under = order[..at]
                            .iter()
                            .rev()
                            .filter_map(|of| match fills.get(of) {
                                Some((_, fill)) => fill.map(|color| faded(color, styles.opacity(*of))),
                                None => None,
                            })
                            .fold(0, crate::color::over);
                        let window = vars
                            .get("--background-base-lowest")
                            .and_then(|value| parse_color(value))
                            .unwrap_or_else(|| base_theme.color("--background-base-lowest"));
                        let under = crate::color::over(under, window | 0xff);
                        sheet = crate::color::over(sheet, faded(under, 1. - opacity));
                    }
                    found = true;
                    break;
                }
            }
        }
        let fill = match fills.get(of) {
            Some((_, fill)) => fill.map(|color| faded(color, opacity)),
            None if of.1 == BoxPart::Itself && of.0.filled_by_default() => break,
            None => None,
        };
        blur = blur.max(styles.blur(*of));
        if let Some(color) = fill {
            sheet = crate::color::over(sheet, color);
        }
        if sheet & 0xff == 0xff {
            opaque = Some(sheet);
            break;
        }
    }
    if !found && let Some((gradient, over, blurred)) = veil {
        bg.gradient = Some(gradient);
        (sheet, blur) = (over, blurred);
        found = true;
    }
    // The colour seen in the window's gaps: the topmost box that is not cleared, when a theme's rule filled it.
    bg.fill = if found {
        order
            .iter()
            .rev()
            .find_map(|of| match fills.get(of) {
                Some((_, Some(color))) if color & 0xff == 0 => None,
                Some((_, fill)) => Some(*fill),
                None => (of.1 == BoxPart::Itself && of.0.filled_by_default()).then_some(None),
            })
            .flatten()
            .filter(|color| color & 0xff == 0xff)
    } else {
        opaque
    };

    // 2. A wallpaper variable the boxes never read, when no box carries a picture: it counts only if a rule
    //    elsewhere reads it whose classes are all known.
    if !any_picture {
        for key in WALLPAPER_VARS.into_iter().filter(|key| wallpaper_reads.contains(*key)) {
            if let Some((url, gradient)) = vars.get(key).and_then(|value| background_picture(value)) {
                bg.image_url = url;
                bg.gradient = gradient;
                break;
            }
        }
    }

    // 3. Blur radius: the sheet's own, or a variable's.
    let blur = if found && blur > 0. { Some(blur) } else { named_blur(vars) };
    bg.blur_px = blur.map_or(0., |px| px.clamp(0.0, 40.0));

    // 4. Shading / dark overlay: what the boxes above the picture add up to, or a variable's.
    bg.shading = if found && sheet & 0xff != 0 { Some(sheet) } else { named_shading(vars) };

    // 5. Background opacity (`--background-opacity`, `--background-brightness`)
    for key in ["--background-opacity", "--background-brightness"] {
        if let Some(val) = vars.get(key)
            && let Some((num, pct)) = eval_numeric(val)
        {
            bg.opacity = (if pct { num / 100.0 } else { num }).clamp(0.05, 1.0);
            break;
        }
    }

    bg
}

/// Parses `linear-gradient([angle | to <dir>,] color [pos], color [pos], ...)`.
pub fn parse_linear_gradient(input: &str) -> Option<GradientSpec> {
    let lower = input.to_ascii_lowercase();
    let idx = lower.find("linear-gradient(")?;
    let after = &input[idx + "linear-gradient(".len()..];
    let close = find_matching_paren(&input[idx + "linear-gradient".len()..])?;
    let inner = &after[..close - 1];
    let parts = split_top_level(inner, ',');
    if parts.len() < 2 {
        return None;
    }

    let first = parts[0].trim().to_ascii_lowercase();
    let (angle_deg, colors) = if let Some(dir) = first.strip_prefix("to ") {
        let angle = match dir.trim() {
            "top" => 0.0,
            "top right" | "right top" => 45.0,
            "right" => 90.0,
            "bottom right" | "right bottom" => 135.0,
            "bottom" => 180.0,
            "bottom left" | "left bottom" => 225.0,
            "left" => 270.0,
            "top left" | "left top" => 315.0,
            _ => return None,
        };
        (angle, &parts[1..])
    } else if first.ends_with("deg") || first.ends_with("rad") || first.ends_with("turn") {
        let (angle, false) = eval_numeric(&first)? else {
            return None;
        };
        if !angle.is_finite() {
            return None;
        }
        (angle, &parts[1..])
    } else {
        (180.0, parts.as_slice())
    };
    if colors.len() < 2 {
        return None;
    }

    // CSS stop fix-up: interpolate each run between the surrounding fixed
    // stops. Invalid colors must not silently change the remaining gradient.
    let mut stops = Vec::with_capacity(colors.len());
    let mut anchor = 0;
    let mut start = 0.0_f32;
    for (i, part) in colors.iter().enumerate() {
        let (color, position) = match crate::color::split_ws_top_level(part).as_slice() {
            [color] => (parse_color(color)?, None),
            [color, position] => {
                let (pos, true) = eval_numeric(position)? else {
                    return None;
                };
                if !pos.is_finite() {
                    return None;
                }
                (parse_color(color)?, Some((pos / 100.).clamp(0., 1.)))
            }
            _ => return None,
        };
        if i == 0 {
            start = position.unwrap_or(0.);
        } else if position.is_some() || i == colors.len() - 1 {
            let end = position.unwrap_or(1.).max(start);
            let step = (end - start) / (i - anchor) as f32;
            for (offset, (_, pos)) in stops[anchor + 1..].iter_mut().enumerate() {
                *pos = start + step * (offset + 1) as f32;
            }
            anchor = i;
            start = end;
        }
        stops.push((color, start));
    }
    Some(GradientSpec { angle_deg, stops })
}

#[cfg(test)]
mod tests {
    use super::{
        compile_stylesheets, eval_length, expand_var_expr, extract_css_url, extract_imports,
        parse_linear_gradient,
    };
    use crate::layout::{IconBox, IconTints};
    use dc_tokens::Theme;
    use std::collections::{HashMap, HashSet};

    #[test]
    fn a_value_with_multibyte_text_next_to_a_var_expands_without_splitting_a_character() {
        let raw = HashMap::from([("--x".to_owned(), "#123456".to_owned())]);
        for expr in ["aé€ var(--x)", "€", "aé€", "ğüş var(--x) çö", "→var(--x)"] {
            let out =
                expand_var_expr(expr, &raw, &mut HashMap::new(), &mut HashSet::new(), Theme::Darker);
            assert_eq!(out.contains("#123456"), expr.contains("var("), "{expr} -> {out}");
        }
    }

    #[test]
    fn resolves_midnight_container_style_and_oklch_and_var_chains() {
        let css = r#"
@import url('https://fonts.googleapis.com/css2?family=Figtree:wght@400;600;700&display=swap');
body {
    --font: 'Figtree', sans-serif;
    --code-font: 'JetBrains Mono', monospace;
}
:root {
    --colors: on;
    --bg-4: oklch(19% 0.01 260);
    --bg-3: oklch(22% 0.01 260);
    --accent-2: #89b4fa;
}
@container style(--colors: on) {
    .theme-dark, .visual-refresh {
        --background-base-low: var(--bg-4);
        --background-base-lower: var(--bg-3);
        --background-brand: var(--accent-2);
        --background-mod-subtle: color-mix(in oklab, var(--accent-2) 15%, transparent);
    }
}
@container style(--colors: off) {
    :root {
        --background-brand: #ff0000 !important;
    }
}
"#;
        let imports = extract_imports(css);
        assert_eq!(imports.len(), 1);
        assert!(imports[0].contains("Figtree"));

        let resolved = compile_stylesheets(&[css], Theme::Darker);
        assert_eq!(resolved.ui_font.as_deref(), Some("Figtree"));
        assert_eq!(resolved.code_font.as_deref(), Some("JetBrains Mono"));
        assert_eq!(resolved.tokens.get("--background-brand"), Some(&0x89b4_faff));
        assert!(resolved.tokens.contains_key("--background-base-low"));
        assert!(resolved.tokens.contains_key("--background-mod-subtle"));
        assert_eq!(resolved.tokens["--background-mod-subtle"] & 0xff, 38);
    }

    #[test]
    fn a_selector_list_inside_is_or_where_matches_when_one_branch_does() {
        // ClearVision's token blocks: the whole list was read as one class name and the block dropped.
        let css = ":is(.theme-dark,.theme-light) { --background-base-low: #123456; }
            :where(.theme-light, .theme-midnight) { --text-muted: #654321; }
            :is(.theme-light,.theme-dark) .lookLink_9OQtot { --text-link: #111111; }";
        let dark = compile_stylesheets(&[css], Theme::Darker).tokens;
        assert_eq!(dark.get("--background-base-low"), Some(&0x123456ff));
        // No branch matches Dark.
        assert_eq!(dark.get("--text-muted"), None);
        // A component rule stays out of the root scope.
        assert_eq!(dark.get("--text-link"), None);
        let onyx = compile_stylesheets(&[css], Theme::Midnight).tokens;
        assert_eq!(onyx.get("--text-muted"), Some(&0x654321ff));
        // `:where()` weighs nothing, so the earlier `:root` keeps its value; `:is()` weighs what it holds.
        let weights = ":root { --text-muted: #111111; --text-link: #111111; }
            :where(.theme-dark) { --text-muted: #222222; }
            :is(.theme-dark) { --text-link: #222222; }";
        let dark = compile_stylesheets(&[weights], Theme::Darker).tokens;
        assert_eq!(dark.get("--text-muted"), Some(&0x111111ff));
        assert_eq!(dark.get("--text-link"), Some(&0x222222ff));
        let light = compile_stylesheets(&[css], Theme::Light).tokens;
        assert_eq!(light.get("--background-base-low"), Some(&0x123456ff));
    }

    #[test]
    fn the_title_bar_height_follows_the_official_top_bar_variable() {
        let height = |css: &str| compile_stylesheets(&[css], Theme::Darker).top_bar_height;
        // T1.
        assert_eq!(height(":root { --custom-app-top-bar-height: 28px; }"), Some(28.));
        // midnight and system24, through their own variable.
        assert_eq!(
            height("body { --top-bar-height: 12px; --custom-app-top-bar-height: var(--top-bar-height); }"),
            Some(12.)
        );
        // Discord Mica, over the official 12px `--space-sm`.
        assert_eq!(
            height(".theme-dark { --custom-app-top-bar-height: calc(24px + var(--space-sm)); }"),
            Some(36.)
        );
        // A theme that only reads it gets the official 32px in its own lengths.
        let reads = compile_stylesheets(
            &[":root { --panel-top: calc(var(--custom-app-top-bar-height) + 8px); }"],
            Theme::Darker,
        );
        assert_eq!(reads.top_bar_height, None);
        let panel_top = reads.vars.get("--panel-top").map(String::as_str);
        assert_eq!(panel_top.and_then(eval_length), Some(40.));
        // Set on a component, it is not the app's.
        assert_eq!(height(".bar_3zSH5d { --custom-app-top-bar-height: 50px; }"), None);
    }

    #[test]
    fn page_headers_and_the_settings_window_follow_the_app_lengths() {
        // midnight's `top-bar.css`, with system24's border and top bar.
        let css = "body { --border-thickness: 2px; --top-bar-height: 12px; --top-bar-button-position: titlebar;
                --custom-app-top-bar-height: var(--top-bar-height); }
            #app-mount {
                --custom-channel-header-height: calc(var(--guildbar-avatar-size) + var(--space-xs) + var(--border-thickness) * 2);
                .subtitleContainer_z_gUBg { height: var(--custom-channel-header-height); }
            }
            @container body style(--top-bar-button-position: titlebar) {
                #app-mount, .modal__F9ieB {
                    --custom-viewport-padding: calc(var(--space-40) + var(--custom-app-top-bar-height) + var(--border-thickness));
                }
            }";
        let theme = compile_stylesheets(&[css], Theme::Darker);
        assert_eq!(theme.channel_header_height, Some(52.));
        assert_eq!(theme.viewport_padding, Some(54.));
        let stock = compile_stylesheets(&["body { --gap: 12px; }"], Theme::Darker);
        assert_eq!(stock.channel_header_height, None);
        assert_eq!(stock.viewport_padding, None);
    }

    #[test]
    fn the_member_list_is_as_wide_as_the_theme_says() {
        let width = |css: &str| compile_stylesheets(&[css], Theme::Darker).member_list_width;
        assert_eq!(width(":root { --custom-member-list-width: 200px; }"), Some(200.));
        assert_eq!(
            width("body { --list: 280px; --custom-member-list-width: calc(var(--list) + var(--space-xs)); }"),
            Some(288.)
        );
        assert_eq!(width("body { --custom-member-list-width: 60px; }"), Some(160.));
        assert_eq!(width("body { --custom-member-list-width: 900px; }"), Some(420.));
        assert_eq!(width("body { --custom-member-list-width: 0; }"), None);
        assert_eq!(width("body { --custom-member-list-width: 20%; }"), None);
        assert_eq!(width("body { --gap: 12px; }"), None);
    }

    #[test]
    fn embedded_fonts_and_pictures_are_kept_and_spaces_in_urls_are_encoded() {
        let css = r#"
            @import url("https://fonts.googleapis.com/css?family=Source Code Pro");
            @font-face { font-family: Icons; src: url(data:application/font-ttf;charset=utf-8;base64,AAEAAA==) format("truetype"); }
            @font-face { font-family: Spaced; src: url("https://example.org/My Font.woff2"); }
            body { background-image: url("data:image/svg+xml;base64,PHN2Zy8+"); }
        "#;
        assert_eq!(
            extract_imports(css),
            ["https://fonts.googleapis.com/css?family=Source%20Code%20Pro"]
        );
        let theme = compile_stylesheets(&[css], Theme::Darker);
        let url = |family: &str| {
            theme
                .font_faces
                .iter()
                .find(|face| face.family == family)
                .map(|face| face.url.as_str())
        };
        assert_eq!(
            url("Icons"),
            Some("data:application/font-ttf;charset=utf-8;base64,AAEAAA==")
        );
        assert_eq!(url("Spaced"), Some("https://example.org/My%20Font.woff2"));
        // An SVG has no wallpaper path; a raster picture does.
        assert_eq!(theme.background.image_url, None);
        let png = "data:image/png;base64,iVBORw0KGgo=";
        let raster = compile_stylesheets(&[&format!(".bg_Fd0FEH {{ background-image: url({png}); }}")], Theme::Darker);
        assert_eq!(raster.background.image_url.as_deref(), Some(png));
        assert_eq!(extract_css_url("url(javascript:alert(1))"), None);
        assert_eq!(extract_css_url("url(data:text/css;base64,Ym9keXt9)"), None);
    }

    #[test]
    fn every_official_derivation_gives_the_palette_value_when_no_theme_changes_it() {
        let close = |a: u32, b: u32| {
            (0..4).all(|i| ((a >> (i * 8)) & 0xff).abs_diff((b >> (i * 8)) & 0xff) <= 1)
        };
        for theme in [Theme::Dark, Theme::Light, Theme::Darker, Theme::Midnight] {
            let mut checked = 0;
            let mut wrong = Vec::new();
            for (name, declaration) in theme.derivations() {
                let value = expand_var_expr(
                    declaration,
                    &HashMap::new(),
                    &mut HashMap::new(),
                    &mut HashSet::new(),
                    theme,
                );
                let Some(color) = crate::color::parse_color(&value) else {
                    continue;
                };
                checked += 1;
                if !close(color, theme.color(name)) {
                    wrong.push(format!("{name}: {declaration} = {color:08x}, palette {:08x}", theme.color(name)));
                }
            }
            assert!(wrong.is_empty(), "{theme:?}: {wrong:#?}");
            // The rest read `-hsl` channel triplets, which the colour palette does not hold.
            assert!(checked > 500, "{theme:?}: only {checked} derivations checked");
        }
    }

    #[test]
    fn official_tokens_follow_the_primitives_a_theme_sets_on_the_root() {
        // Dark Matter recolours the blurple ramp; Darker's `--icon-brand` and `--tabs-indicator-default` read
        // `--blurple-36`, Ash's read `--blurple-26`.
        let dark_matter = ":root { --accentcolor: 37, 172, 232; --blurple-36: rgba(var(--accentcolor), 0.36); }";
        let darker = compile_stylesheets(&[dark_matter], Theme::Darker).tokens;
        assert_eq!(darker.get("--icon-brand"), Some(&0x25ac_e85c));
        assert_eq!(darker.get("--tabs-indicator-default"), Some(&0x25ac_e85c));
        let ash = compile_stylesheets(&[dark_matter], Theme::Dark).tokens;
        assert_eq!(ash.get("--icon-brand"), None);
        // Set on `body`, it changes nothing the root derives.
        let body = compile_stylesheets(&["body { --blurple-36: #ff0000; }"], Theme::Darker).tokens;
        assert_eq!(body.get("--icon-brand"), None);
        // What the theme sets itself is kept.
        let own = compile_stylesheets(
            &[":root { --blurple-36: #ff0000; } body { --icon-brand: #00ff00; }"],
            Theme::Darker,
        )
        .tokens;
        assert_eq!(own.get("--icon-brand"), Some(&0x00ff_00ff));
    }

    #[test]
    fn a_spoiler_reads_its_color_where_discord_does() {
        const HIDDEN: &str = "--spoiler-hidden-background";
        const HOVER: &str = "--spoiler-hidden-background-hover";
        let spoiler = |css: &str| {
            let tokens = compile_stylesheets(&[css], Theme::Darker).tokens;
            (tokens.get(HIDDEN).copied(), tokens.get(HOVER).copied())
        };
        // Midnight's own rule, with its placeholder colors.
        let midnight = ":root { --colors: on; }
            @container root style(--colors: on) {
                body, .theme-dark:not(.custom-user-profile-theme) {
                    --spoiler-hidden-background: yellow;
                    --spoiler-hidden-background-hover: lime;
                    --text-muted: #123456;
                }
            }";
        assert_eq!(spoiler(midnight), (None, None));
        let tokens = compile_stylesheets(&[midnight], Theme::Darker).tokens;
        assert_eq!(tokens.get("--text-muted"), Some(&0x123456ff));
        assert_eq!(
            spoiler("body { --spoiler-hidden-background: yellow; }"),
            (None, None)
        );
        for root in [":root", "html", ".theme-dark"] {
            let css = format!("{root} {{ --c: #565f89; --spoiler-hidden-background: var(--c); }}");
            assert_eq!(spoiler(&css), (Some(0x565f89ff), None), "{root}");
        }
        // The painted variable itself works anywhere and wins.
        assert_eq!(
            spoiler(
                ":root { --spoiler-hidden-background: #565f89; }
                 body { --__spoiler-background-color--hidden: #394b70; }"
            ),
            (Some(0x394b70ff), None)
        );
    }

    #[test]
    fn respects_theme_polarity_and_important_precedence() {
        let css = r#"
.theme-dark { --text-default: #cdd6f4; }
.theme-light { --text-default: #4c4f69; }
:root { --brand-500: #cba6f7 !important; }
.theme-dark { --brand-500: #111111; }
"#;
        let dark = compile_stylesheets(&[css], Theme::Darker);
        assert_eq!(dark.tokens.get("--text-default"), Some(&0xcdd6_f4ff));
        assert_eq!(dark.tokens.get("--brand-500"), Some(&0xcba6_f7ff));

        let light = compile_stylesheets(&[css], Theme::Light);
        assert_eq!(light.tokens.get("--text-default"), Some(&0x4c4f_69ff));
    }

    #[test]
    fn matches_commented_and_not_profile_selectors_from_midnight_and_catppuccin() {
        let css = r#"
/* animations.css */ body, .theme-dark:not(.custom-user-profile-theme) {
    --background-base-low: #1e1e2e;
}
.visual-refresh.theme-dark, .visual-refresh .theme-dark {
    --text-default: #cdd6f4;
}
"#;
        let res = compile_stylesheets(&[css], Theme::Darker);
        assert_eq!(res.tokens.get("--background-base-low"), Some(&0x1e1e_2eff));
        assert_eq!(res.tokens.get("--text-default"), Some(&0xcdd6_f4ff));
    }

    #[test]
    fn extracts_clearvision_background_and_gradient_and_font_face() {
        let css = r#"
@font-face {
    font-family: 'InterCustom';
    font-weight: 600;
    font-style: normal;
    src: url('https://cdn.example.com/inter.woff2') format('woff2');
}
:root {
    --background-image: url('https://example.com/wallpaper.png');
    --background-blur: 6px;
    --background-shading: rgba(10, 12, 18, 0.65);
    --main-color: #2780e6;
}
.bg_Fd0FEH { background: var(--background-image) center/cover no-repeat; }
"#;
        let res = compile_stylesheets(&[css], Theme::Darker);
        assert_eq!(
            res.background.image_url.as_deref(),
            Some("https://example.com/wallpaper.png")
        );
        assert!((res.background.blur_px - 6.0).abs() < 1e-4);
        assert_eq!(res.background.shading, Some(0x0a0c_12a6));
        assert_eq!(res.tokens.get("--brand-500"), Some(&0x2780_e6ff));
        assert_eq!(res.font_faces.len(), 1);
        assert_eq!(res.font_faces[0].family, "InterCustom");
        assert_eq!(res.font_faces[0].weight, 600);

        let grad = parse_linear_gradient("linear-gradient(135deg, #1e1e2e 0%, #313244 100%)").unwrap();
        assert_eq!(grad.angle_deg, 135.0);
        assert_eq!(grad.stops.len(), 2);
    }

    #[test]
    #[ignore = "reads real theme CSS files from DC_THEMES_QA_DIR when manually run"]
    fn qa_real_world_themes_report() {
        let dir = std::env::var("DC_THEMES_QA_DIR").expect("DC_THEMES_QA_DIR");
        let p = std::path::Path::new(&dir);
        let cat = std::fs::read_to_string(p.join("catppuccin_mocha.css")).unwrap();
        let cat_res = compile_stylesheets(&[&cat], Theme::Darker);
        println!(
            "Catppuccin Mocha: tokens={}, vars={}, bg_low={:08x?}, brand={:08x?}, text={:08x?}",
            cat_res.tokens.len(),
            cat_res.vars.len(),
            cat_res.tokens.get("--background-base-low"),
            cat_res.tokens.get("--brand-500"),
            cat_res.tokens.get("--text-default"),
        );

        let mid_base = std::fs::read_to_string(p.join("midnight_base.css")).unwrap();
        let mid_theme = std::fs::read_to_string(p.join("midnight_theme.css")).unwrap();
        let mid_res = compile_stylesheets(&[&mid_base, &mid_theme], Theme::Darker);
        println!(
            "Midnight: tokens={}, vars={}, ui_font={:?}, bg_low={:08x?}, brand={:08x?}, text={:08x?}",
            mid_res.tokens.len(),
            mid_res.vars.len(),
            mid_res.ui_font,
            mid_res.tokens.get("--background-base-low"),
            mid_res.tokens.get("--background-brand"),
            mid_res.tokens.get("--text-default"),
        );

        let cv_base = std::fs::read_to_string(p.join("clearvision_base.css")).unwrap();
        let cv_theme = std::fs::read_to_string(p.join("clearvision_theme.css")).unwrap();
        let cv_res = compile_stylesheets(&[&cv_base, &cv_theme], Theme::Darker);
        println!(
            "ClearVision v7: tokens={}, vars={}, ui_font={:?}, bg_img={:?}, blur={}, shading={:08x?}, brand={:08x?}",
            cv_res.tokens.len(),
            cv_res.vars.len(),
            cv_res.ui_font,
            cv_res.background.image_url,
            cv_res.background.blur_px,
            cv_res.background.shading,
            cv_res.tokens.get("--brand-500"),
        );
    }

    #[test]
    fn separated_input_reads_the_border_from_the_message_list() {
        let css = r#"
            body { --custom-chatbar: separated; }
            @container body style(--custom-chatbar: separated) {
                .chatContent_z_gUBg { border-radius: 0; border: none; }
                .messagesWrapper_8AE1Qq {
                    border-radius: 13px;
                    border: 1px solid #224466;
                    background-color: #112233;
                }
            }
        "#;
        let layout = compile_stylesheets(&[PANELS_CSS, css], Theme::Darker)
            .layout
            .unwrap();
        assert_eq!(layout.radius, 13.);
        assert_eq!(layout.border_width, 1.);
        assert_eq!(layout.border_color, Some(0x224466ff));
        assert_eq!(layout.background, Some(0x112233ff));
        let normal = "body { --custom-chatbar: off; }";
        let layout = compile_stylesheets(&[PANELS_CSS, css, normal], Theme::Darker)
            .layout
            .unwrap();
        assert_eq!(layout.radius, 16.);
        assert_eq!(layout.border_width, 2.);
    }

    #[test]
    fn gradients_keep_explicit_stops_and_distribute_runs_between_them() {
        let grad = parse_linear_gradient(
            "linear-gradient(100grad, #f00 40%, #0f0, #00f 80%, transparent)",
        )
        .unwrap();
        assert_eq!(grad.angle_deg, 90.);
        assert_eq!(
            grad.stops,
            [
                (0xff0000ff, 0.4),
                (0x00ff00ff, 0.6),
                (0x0000ffff, 0.8),
                (0, 1.)
            ]
        );
        let fade = parse_linear_gradient(
            "linear-gradient(to right, color-mix(in hsl, #00ff00, transparent 90%) calc(20% + 20%), transparent)",
        ).unwrap();
        assert_eq!(fade.stops, [(0x00ff001a, 0.4), (0, 1.)]);
        let reversed = parse_linear_gradient("linear-gradient(red 80%, blue 50%)").unwrap();
        assert_eq!(reversed.stops[1].1, 0.8);
    }

    #[test]
    fn invalid_gradients_do_not_silently_change_direction_or_drop_stops() {
        for input in [
            "linear-gradient(NaNdeg, red, #345)",
            "linear-gradient(to nowhere, red, blue)",
            "linear-gradient(90deg, red, invalid, blue)",
            "linear-gradient(red NaN%, blue)",
            "linear-gradient(to right, red, blue,)",
        ] {
            assert!(parse_linear_gradient(input).is_none(), "{input}");
        }
    }

    #[test]
    fn image_only_home_tile_does_not_become_a_wallpaper() {
        let options = r#"body {
            --custom-dms-icon: hide;
            --custom-dms-background: image;
            --art: url('https://example.org/icon.png');
            --dms-background-image-url: var(--art);
            --dms-background-image-size: contain;
        }"#;
        let theme = compile_stylesheets(&[PANELS_CSS, options], Theme::Darker);
        assert_eq!(
            theme.layout.unwrap().shell.home_icon,
            crate::layout::HomeIcon::ImageOnly
        );
        assert_eq!(
            theme.home_fill,
            Some(super::HomeFill::Image {
                url: "https://example.org/icon.png".to_owned(),
                contain: true,
            })
        );
        assert!(!theme.background.is_active());
        assert!(
            compile_stylesheets(&[options], Theme::Darker)
                .home_fill
                .is_none()
        );
        let hide = "body { --custom-dms-background: off; }";
        let theme = compile_stylesheets(&[PANELS_CSS, options, hide], Theme::Darker);
        assert_eq!(
            theme.layout.unwrap().shell.home_icon,
            crate::layout::HomeIcon::Hidden
        );
        assert!(theme.home_fill.is_none());
    }

    #[test]
    fn highlighted_edges_follow_the_matching_theme_scope_and_cascade() {
        let options = r#"
            :root { --colors: on; --accent-2: #ef9896; --text-2: #e1def5; }
            @container root style(--colors: on) {
                .other, .mentioned_SY_P2T:before { background-color: var(--accent-2) !important; }
                .replying_SY_P2T::before { background-color: var(--text-2); }
            }
            .mentioned_SY_P2T::before { background-color: red; }
            .other .replying_SY_P2T::before { background-color: red; }
        "#;
        let shell = compile_stylesheets(&[PANELS_CSS, options], Theme::Darker)
            .layout
            .unwrap()
            .shell;
        assert_eq!(shell.mention_edge, Some(0xef9896ff));
        assert_eq!(shell.reply_edge, Some(0xe1def5ff));
        let disabled = ":root { --colors: off; }";
        let shell = compile_stylesheets(&[PANELS_CSS, options, disabled], Theme::Darker)
            .layout
            .unwrap()
            .shell;
        assert_eq!(shell.mention_edge, Some(0xff0000ff));
        assert_eq!(shell.reply_edge, None);
    }

    #[test]
    fn only_explicit_standard_and_bundled_dm_icons_get_tints() {
        let theme = r#"body {
            --custom-dms-icon: off;
            --accent: #334455;
            --dms-icon-color-before: var(--accent);
            --dms-icon-color-after: #fed;
        }"#;
        let shell = |extra: &str| {
            compile_stylesheets(&[PANELS_CSS, theme, extra], Theme::Darker)
                .layout
                .unwrap()
                .shell
        };
        let normal = shell("");
        assert_eq!(normal.home_color, Some(0x334455ff));
        assert_eq!(normal.home_selected, Some(0xffeeddff));
        let unsupported =
            shell("body { --custom-dms-icon: custom; --dms-icon-svg-url: url(other.svg); }");
        assert_eq!(unsupported.home_icon, crate::layout::HomeIcon::Standard);
        assert_eq!(
            (unsupported.home_color, unsupported.home_selected),
            (None, None)
        );
    }

    #[test]
    fn an_explicit_body_variable_takes_precedence_over_an_inherited_root_value() {
        let preset = ":root { --border-hover: #333 !important; --gap: 14px; }";
        let body = "body { --border-hover: #ff1155; --gap: 8px; }";
        let parse = |extra: &str| {
            compile_stylesheets(&[PANELS_CSS, body, preset, extra], Theme::Darker)
                .layout
                .unwrap()
        };
        let layout = parse("");
        assert_eq!(layout.gap, 8.);
        assert_eq!(layout.shell.border_hover, Some(0xff1155ff));
        assert_eq!(
            parse("body.theme-dark {--border-hover:#123;} body {--border-hover:#abc;}")
                .shell
                .border_hover,
            Some(0x112233ff)
        );
        assert_eq!(
            parse("body.theme-dark {--border-hover:#123;} body {--border-hover:#abc!important;}")
                .shell
                .border_hover,
            Some(0xaabbccff)
        );
        assert_eq!(
            parse("body {--border-hover:#123!important;} #app-mount {--border-hover:#def;}")
                .shell
                .border_hover,
            Some(0xddeeffff)
        );
        assert_eq!(
            parse(":root,body {--border-hover:#123;} body {--border-hover:#abc;}")
                .shell
                .border_hover,
            Some(0xaabbccff)
        );
    }

    #[test]
    fn rows_follow_scoped_hover_margins_and_the_animation_setting() {
        let rules = r#"
        body {
            --animations: on;
            --list-item-transition: .18s ease-in;
            --border-hover-transition: 120ms linear;
            --edge: #abc;
            --border-hover: var(--edge);
        }
        @container body style(--animations: on) {
            .wrapper_TNyK-N:hover .link_TNyK-N,
            .side_6zZYhF .item_6zZYhF:hover { margin-left: var(--gap); }
            .container_J1Adu_:hover, .channel_zln_tS:hover { margin-left: 18px; }
            .unread_TNyK-N { margin-left: -4px; }
            .wrapper_TNyK-N:hover .unread_TNyK-N { margin-left: 4px; }
            .typeThread_TNyK-N .unread_TNyK-N { margin-left: -8px; }
            .wrapper_TNyK-N.typeThread_TNyK-N:hover .unread_TNyK-N { margin-left: 0px; }
        }
        .unrelated .wrapper_TNyK-N:hover .link_TNyK-N { margin-left: 30px !important; }
        .other .channel_zln_tS:hover { margin-left: 25px; }
        "#;
        let load = |extra: &str| {
            compile_stylesheets(&[PANELS_CSS, rules, extra], Theme::Darker)
                .layout
                .unwrap()
                .shell
        };
        let enabled = load("");
        assert_eq!(enabled.border_hover, Some(0xaabbccff));
        assert_eq!(enabled.border_transition.ms, 120.);
        let hover = enabled.list_hover.unwrap();
        assert_eq!(hover.transition.ms, 180.);
        assert_eq!(hover.channel, Some(10.));
        assert_eq!(hover.setting, Some(10.));
        assert_eq!(hover.member, Some(18.));
        assert_eq!(hover.dm, Some(18.));
        assert_eq!(hover.unread, Some([-4., 4.]));
        assert_eq!(hover.thread_unread, Some([-8., 0.]));
        assert!(load("body { --animations: off; }").list_hover.is_none());
        assert_eq!(
            load(".channel_zln_tS:hover { margin-left: 20px; }")
                .list_hover
                .unwrap()
                .dm,
            Some(20.)
        );
        assert!(
            compile_stylesheets(&[rules], Theme::Darker)
                .layout
                .is_none()
        );
    }

    #[test]
    fn plugin_switches_need_both_active_track_and_thumb_rules() {
        let css = r#"
        :root { --colors: on; --accent-2: #ffaacc; }
        @container root style(--colors: on) {
            .vc-switch-container { background-color: #333 !important; }
            .vc-switch-container.vc-switch-checked { background-color: var(--accent-2) !important; }
            .vc-switch-container .vc-switch-slider > svg > path { fill: #555; }
            .vc-switch-container .vc-switch-slider rect[fill='white'] { fill: #ddd; }
            .vc-switch-container.vc-switch-checked .vc-switch-slider rect[fill="white"] { fill: #111; }
        }
        "#;
        let palette = |extra: &str| {
            compile_stylesheets(&[PANELS_CSS, css, extra], Theme::Darker)
                .layout
                .unwrap()
                .shell
                .plugin_switch
        };
        let switch = palette("").unwrap();
        assert_eq!(switch.track, [0x333333ff, 0xffaaccff]);
        assert_eq!(switch.thumb, [0xddddddff, 0x111111ff]);
        assert!(palette(":root { --colors: off; }").is_none());
        let one_rule = ".vc-switch-container { background-color: #333; }";
        assert!(
            compile_stylesheets(&[PANELS_CSS, one_rule], Theme::Darker)
                .layout
                .unwrap()
                .shell
                .plugin_switch
                .is_none()
        );
    }

    #[test]
    fn panel_blur_uses_only_selected_popups_and_preserves_the_alpha() {
        let rules = r#"
        body { --panel-blur:on; --blur-amount:12px; --bg-floating:#12345688; }
        @container body style(--panel-blur: on) {
            .menu_M3qk4j, .tooltip_3_v8qp, .contentWrapper_58b0l2, .autocomplete_rg6La1,
            .messagesPopoutWrap_6bgemo, .container_cbVzxY, .popover_DpHsW6.popover_DpHsW6 { background:var(--bg-floating); }
            .menu_M3qk4j { background-color:#18233088; }
            .other .tooltip_3_v8qp { background:#999 !important; }
        }
        .embedFull_XyW1ZT { border-radius: var(--radius-md); }
        "#;
        let load = |extra: &str| {
            compile_stylesheets(&[PANELS_CSS, rules, extra], Theme::Darker)
                .layout
                .unwrap()
                .shell
        };
        let shell = load("");
        let surfaces = shell.popups.unwrap();
        assert_eq!(surfaces.blur_px, 12.);
        assert_eq!(surfaces.menu, Some(0x18233088));
        for actual in [
            surfaces.picker,
            surfaces.tooltip,
            surfaces.autocomplete,
            surfaces.inbox,
            surfaces.toolbar,
            surfaces.suggestions,
        ] {
            assert_eq!(actual, Some(0x12345688));
        }
        assert_eq!(shell.embed_radius, Some(12.));
        assert!(load("body { --panel-blur:off; }").popups.is_none());
        assert_eq!(
            load("body { --blur-amount:10000px; }")
                .popups
                .unwrap()
                .blur_px,
            64.
        );
        assert_eq!(
            load("body { --blur-amount:0px; }").popups.unwrap().blur_px,
            0.
        );
        assert_eq!(
            load(".menu_M3qk4j { background: #111 !important; }")
                .popups
                .unwrap()
                .menu,
            Some(0x111111ff)
        );
        assert!(
            compile_stylesheets(&[rules], Theme::Darker)
                .layout
                .is_none()
        );
    }

    #[test]
    fn the_selector_sample_never_splits_a_multibyte_name() {
        let sheet = format!(".{}üğüşiçö {{ margin-left: 18px; }}", "a".repeat(67));
        let parsed = compile_stylesheets(&[&sheet], Theme::Darker);
        assert!(parsed.diagnostics.unsupported_samples[0].ends_with("..."));
    }

    #[test]
    fn panel_title_and_divider_options_use_resolved_values_and_safe_defaults() {
        use crate::layout::TitlePosition;

        let options = r#"
            body {
                --location: left;
                --top-bar-button-position: off;
                --top-bar-title-position: var(--location);
                --subtle-top-bar-title: on;
                --divider-thickness: calc(var(--gap) - 6px);
            }
        "#;
        let shell = |css: &str| {
            compile_stylesheets(&[PANELS_CSS, options, css], Theme::Darker)
                .layout
                .unwrap()
                .shell
        };
        let left = shell("");
        assert!(!left.chat_header_bar);
        assert_eq!(left.title_position, TitlePosition::Left);
        assert!(left.subtle_title);
        assert_eq!(left.divider_thickness, Some(4.));
        let hidden = shell("body { --top-bar-title-position: hide; --divider-thickness: 100px; }");
        assert_eq!(hidden.title_position, TitlePosition::Hidden);
        assert_eq!(hidden.divider_thickness, Some(8.));
        let reset = shell(
            "body { --top-bar-title-position: off; --subtle-top-bar-title: off; --divider-thickness: 50%; }",
        );
        assert_eq!(reset.title_position, TitlePosition::Center);
        assert!(!reset.subtle_title);
        assert_eq!(reset.divider_thickness, None);
        assert!(
            compile_stylesheets(&[options], Theme::Darker)
                .layout
                .is_none()
        );
    }

    #[test]
    fn the_rail_mark_and_the_moved_window_buttons_take_the_themes_sizes() {
        // midnight's `.item__o8_Xq` rule and its window button options.
        let css = "body { --custom-guild-list-padding: 12px; --top-bar-button-position: titlebar;
                --custom-window-controls: off; --window-control-size: 14px; }
            .item__o8_Xq {
                width: 4px;
                border-radius: 4px;
                margin-left: calc((var(--custom-guild-list-padding) - 4px) / 2);
            }";
        let shell = |sources: &[&str]| {
            compile_stylesheets(sources, Theme::Darker)
                .layout
                .unwrap()
                .shell
        };
        let themed = shell(&[PANELS_CSS, css]);
        assert_eq!(themed.button_size, Some(28.));
        let mark = themed.rail_pill.expect("rail mark");
        assert_eq!((mark.left, mark.width, mark.radius), (4., 4., Some(4.)));
        // system24's unrounding squares it.
        let square = shell(&[PANELS_CSS, css, "* { border-radius: 0 !important; }"]);
        assert_eq!(square.rail_pill.unwrap().radius, Some(0.));
        // Buttons in the title bar, or drawn as circles, keep their own size.
        assert_eq!(
            shell(&[
                PANELS_CSS,
                css,
                "body { --top-bar-button-position: serverlist; }"
            ])
            .button_size,
            None
        );
        assert_eq!(
            shell(&[PANELS_CSS, css, "body { --custom-window-controls: on; }"]).button_size,
            None
        );
        assert_eq!(shell(&[PANELS_CSS]).rail_pill, None);
    }

    #[test]
    fn panel_options_follow_the_cascade_and_ignore_unknown_masks() {
        let options = r#"
            body {
                --custom-window-controls: on;
                --window-control-size: 14px;
                --idle: #ffaa00;
                --online: #00dd44;
                --dnd: #cc3344;
                --top-bar-height: var(--gap);
                --top-bar-button-position: titlebar;
                --custom-chatbar: separated;
                --chatbar-height: 47px;
                --custom-dms-icon: custom;
                --dms-icon-svg-url: url('https://refact0r.github.io/midnight-discord/assets/Font_Awesome_5_solid_moon.svg');
                --dms-icon-svg-size: 90%;
                --dms-icon-color-before: var(--online);
            }
        "#;
        let resolved = compile_stylesheets(&[PANELS_CSS, options], Theme::Darker);
        let shell = resolved.layout.unwrap().shell;
        assert!(shell.chat_header_bar);
        assert_eq!(shell.top_gap, Some(10.));
        assert_eq!(shell.control_size, Some(14.));
        assert_eq!(
            shell.control_colors,
            [Some(0xffaa00ff), Some(0x00dd44ff), Some(0xcc3344ff)]
        );
        assert_eq!(shell.home_icon, crate::layout::HomeIcon::Moon);
        assert_eq!(shell.home_color, Some(0x00dd44ff));
        assert!((shell.home_size.unwrap() - 23.4).abs() < 0.01);
        assert!(shell.separate_input);
        assert_eq!(shell.input_height, Some(47.));
        let override_css = r#"body {
            --custom-window-controls: off;
            --custom-chatbar: off;
            --chatbar-height: 4000px;
            --dms-icon-svg-url: url(unknown.svg);
            --top-bar-button-position: off;
        }"#;
        let resolved = compile_stylesheets(&[PANELS_CSS, options, override_css], Theme::Darker);
        let shell = resolved.layout.unwrap().shell;
        assert!(!shell.chat_header_bar && !shell.separate_input);
        assert!(shell.control_size.is_none());
        assert_eq!(shell.input_height, Some(80.));
        assert_eq!(shell.home_icon, crate::layout::HomeIcon::Standard);
        assert!(
            compile_stylesheets(&[options], Theme::Darker)
                .layout
                .is_none()
        );
    }

    /// The floating-panel pattern of Midnight's `main.css` and `user-panel.css`: a panel rule listing the main
    /// window's boxes among other selectors, margins in `var(--gap)`, a toggle declared with `@property`.
    const PANELS_CSS: &str = r#"
@property --small-user-panel { syntax: 'off | on'; inherits: false; initial-value: off; }
body {
    --gap: 10px;
    --border-thickness: 2px;
    --border-subtle: #ff0000;
}
.container_rhYbEd > .toolbar_rhYbEd,
.guilds_pog62O,
.sidebarList_pog62O,
.chatContent_z_gUBg,
.container_86es0b {
    background-color: var(--background-base-lower);
    border-radius: var(--radius-lg);
    border: var(--border-thickness) solid var(--border-subtle);
    &:hover { border-color: #00ff00; }
}
.guilds_pog62O:hover { margin-right: 99px; }
.sidebar_pog62O { margin: 0 var(--gap) var(--gap) var(--gap); }
.guilds_pog62O {
    margin-bottom: calc(var(--custom-app-panels-height, 0) + var(--gap));
    margin-right: var(--gap);
}
.container_86es0b { margin-left: var(--gap); }
@container body style(--small-user-panel: on) {
    .guilds_pog62O { margin-bottom: 0; }
}
"#;

    #[test]
    fn panel_rules_give_the_floating_layout() {
        let res = compile_stylesheets(&[PANELS_CSS], Theme::Darker);
        let layout = res.layout.expect("layout");
        assert_eq!(layout.gap, 10.);
        // `--radius-lg` is the official client's 16px when the theme leaves it alone.
        assert_eq!(layout.radius, 16.);
        assert_eq!(layout.border_width, 2.);
        assert_eq!(layout.border_color, Some(0xff00_00ff));
        assert_eq!(
            layout.background,
            Some(Theme::Darker.color("--background-base-lower"))
        );
        // `@property`'s `off` keeps the server list above the user panel.
        assert!(!layout.rail_full_height);

        let small = format!("{PANELS_CSS}\nbody {{ --small-user-panel: on; }}");
        let res = compile_stylesheets(&[&small], Theme::Darker);
        assert!(res.layout.expect("layout").rail_full_height);
    }

    #[test]
    fn frame_boxes_take_fill_corner_and_border_from_their_class_rules_without_a_gap() {
        use crate::layout::{FrameBox, ThemeFrame};
        assert_eq!(compile_stylesheets(&[], Theme::Darker).frame, ThemeFrame::default());
        // Translucence, ClearVision and Dark+ on the pinned build's classes (module 795186).
        let css = r#"
:root { --app-radius: 8px; --shade: 0, 0, 0; }
.panels_pog62O { border: none; }
.panels_pog62O { background-color: transparent; border-radius: calc(var(--app-radius) / 1.5); }
.sidebarList_pog62O { border-top-left-radius: 10px; border: none; }
.guilds_pog62O { background: rgba(var(--shade), 0.5); }
.panels_pog62O { border: 2px solid #bb86fc !important; }
.panels_pog62O { border: none; }
"#;
        let res = compile_stylesheets(&[css], Theme::Darker);
        assert_eq!(res.layout, None, "no gap, no floating layout");
        let panels = res.frame.panels;
        assert_eq!(panels.background, Some(0x0000_0000));
        assert!((panels.radius.expect("radius") - 8. / 1.5).abs() < 0.01);
        assert_eq!((panels.border_width, panels.border_color), (Some(2.), Some(0xbb86_fcff)));
        assert_eq!(
            res.frame.sidebar_list,
            FrameBox { radius: Some(10.), border_width: Some(0.), ..FrameBox::default() }
        );
        assert_eq!(res.frame.guilds.background, Some(0x0000_0080));

        // A wallpaper is not a fill, and the old name of another part's class matches nothing.
        let css = ".guilds_pog62O { background: url(https://example.com/a.png) center; }
#app-mount .panels_f8dc5f { background: red; border: none; }";
        assert_eq!(compile_stylesheets(&[css], Theme::Darker).frame, ThemeFrame::default());
    }

    #[test]
    fn no_layout_without_space_between_panels() {
        assert_eq!(compile_stylesheets(&[], Theme::Darker).layout, None);
        let css = r#"
.chatContent_z_gUBg { border-radius: 8px; border: 1px solid red; }
.guilds_pog62O.extra_x { margin-right: 12px; }
.wrapper .guilds_pog62O { margin-right: 12px; }
.guilds_pog62O + div { margin-right: 12px; }
"#;
        assert_eq!(compile_stylesheets(&[css], Theme::Darker).layout, None);
        let scoped = "#app-mount .theme-dark .guilds_pog62O { margin-right: var(--space-8); }";
        assert_eq!(
            compile_stylesheets(&[scoped], Theme::Darker)
                .layout
                .map(|l| l.gap),
            Some(8.)
        );
    }

    #[test]
    fn property_initial_value_switches_container_blocks() {
        let css = r#"
@property --colors { syntax: 'off | on'; inherits: false; initial-value: on; }
@container root style(--colors: on) {
    .theme-dark { --background-brand: #123456; }
}
"#;
        let res = compile_stylesheets(&[css], Theme::Darker);
        assert_eq!(res.tokens.get("--background-brand"), Some(&0x1234_56ff));
        let off = format!("{css}\n:root {{ --colors: off; }}");
        let res = compile_stylesheets(&[&off], Theme::Darker);
        assert_ne!(res.tokens.get("--background-brand"), Some(&0x1234_56ff));
    }

    #[test]
    fn icons_take_the_colour_their_box_gives_the_svg_or_the_path() {
        let icons = |css: &str| compile_stylesheets(&[css], Theme::Darker).icons;
        // Dark+: `color` on the path, `fill` on it, and `color` on the svg.
        let dark_plus = icons(
            ":root { --darkplus-sec: #bb86fc; }
            .iconWrapper_ybUK7Z path { color: var(--darkplus-sec); }
            .linkButtonIcon_zln_tS path { color: var(--darkplus-sec); }
            .actionButton_5GqXgh path { color: var(--darkplus-sec); }
            .actionIcon_Wx6SnQ path { fill: var(--darkplus-sec); }
            .button_Z0MHyc path { fill: var(--darkplus-sec); }
            .buttonWrapper_hfM7yP svg { color: var(--darkplus-sec); }
            button.button_Y-8oZW .lottieIcon_69Onuk svg path { fill: var(--darkplus-sec) !important; }",
        );
        let purple = Some(0xbb86_fcff);
        for icon_box in [
            IconBox::HeaderBar,
            IconBox::HomeLink,
            IconBox::FriendsAction,
            IconBox::ChannelAction,
            IconBox::MessageToolbar,
            IconBox::ComposerButton,
            IconBox::AccountButton,
        ] {
            assert_eq!(dark_plus.get(icon_box), purple, "{icon_box:?}");
        }
        // The path's own fill wins over the colour the svg passes down, whatever their weight.
        let both = icons(
            ".theme-dark .button_Z0MHyc svg { color: #ff0000; } .button_Z0MHyc > path { fill: #0000ff; }",
        );
        assert_eq!(both.message_toolbar, Some(0x0000_ffff));
        // `fill` on the svg loses to the path's `fill="currentColor"`; `fill: currentColor` on the path keeps `color`.
        assert_eq!(icons(".linkButtonIcon_zln_tS svg { fill: #ff0000; }").home_link, None);
        let current = icons(".actionButton_5GqXgh path { fill: currentColor; color: #00ff00; }");
        assert_eq!(current.friends_action, Some(0x00ff_00ff));
        // A box under a class the build does not have, or the lottie icon outside the account panel button, is not
        // styled.
        assert_eq!(icons(".container-2cd8Mz .iconWrapper_ybUK7Z path { color: #ff0000; }").header_bar, None);
        assert_eq!(icons(".lottieIcon_69Onuk svg path { fill: #ff0000; }").account_button, None);
        assert_eq!(IconTints::default(), icons(""));
    }

    #[test]
    fn a_box_passes_its_own_colour_to_its_icons_at_rest() {
        let icons = |css: &str| compile_stylesheets(&[css], Theme::Darker).icons;
        // Dark+: the title bar's inbox and help, the composer's buttons and the account panel's.
        let dark_plus = icons(
            ":root { --darkplus-sec: #bb86fc; }
            .clickable_fErCLM { color: var(--darkplus-sec); }
            .button_hfM7yP { color: var(--darkplus-sec); }
            button.button_Y-8oZW { color: var(--darkplus-sec); }",
        );
        let purple = Some(0xbb86_fcff);
        for icon_box in [IconBox::TitleBarButton, IconBox::ComposerButton, IconBox::AccountButton] {
            assert_eq!(dark_plus.box_color(icon_box), purple, "{icon_box:?}");
            // The box's colour is no icon colour of its own: hover and selected keep official's.
            assert_eq!(dark_plus.get(icon_box), None, "{icon_box:?}");
        }
        // A hovered or selected box is not the box at rest.
        let hovered = icons(".clickable_fErCLM:hover { color: #ff0000; } .clickable_fErCLM.selected_fErCLM { color: #ff0000; }");
        assert_eq!(hovered.box_color(IconBox::TitleBarButton), None);
        // A bare `.button_Y-8oZW` loses to official's `button.button_Y-8oZW`; a theme scope before it wins.
        assert_eq!(icons(".button_Y-8oZW { color: #ff0000; }").box_color(IconBox::AccountButton), None);
        let scoped = icons(".theme-dark .button_Y-8oZW { color: #ff0000; }");
        assert_eq!(scoped.box_color(IconBox::AccountButton), Some(0xff00_00ff));
        // The svg's own colour is a tint in every state.
        let svg = icons(".clickable_fErCLM svg { color: #00ff00; }");
        assert_eq!(svg.get(IconBox::TitleBarButton), Some(0x00ff_00ff));
        assert_eq!(svg.box_color(IconBox::TitleBarButton), None);
    }

    #[test]
    fn a_header_bar_takes_a_theme_fill_as_strong_as_officials() {
        let header = |css: &str| compile_stylesheets(&[css], Theme::Darker).surfaces.header_bar_bg;
        let red = Some(0xff00_00ff);
        // Dark+: both of the bar's classes.
        assert_eq!(header(".container_ybUK7Z.themed_ybUK7Z { background: #212121; }"), Some(0x2121_21ff));
        // One class with a class, `:root` or id in front of it, as official's `.theme-dark .themed_ybUK7Z`.
        assert_eq!(header(".theme-dark .themed_ybUK7Z { background-color: #ff0000; }"), red);
        assert_eq!(header(":root .container_ybUK7Z { background-color: #ff0000; }"), red);
        assert_eq!(header("#app-mount .themed_ybUK7Z { background-color: #ff0000; }"), red);
        // A lone class, or one behind `html` and `body` only, loses to official's rule unless `!important`.
        assert_eq!(header(".themed_ybUK7Z { background: #ff0000; }"), None);
        assert_eq!(header("html body .container_ybUK7Z { background-color: #ff0000; }"), None);
        assert_eq!(header(".container_ybUK7Z { background-color: #ff0000 !important; }"), red);
        // A shorthand without a colour clears the bar.
        assert_eq!(header(".themed_ybUK7Z { background: 0 0 !important; }"), Some(0));
        // ClearVision: a relative colour, behind a theme list.
        let clear_vision = ":root { --hsl-background-shading: hsl(0 0% 0%); --background-shading-percent: 1; }
            :is(.theme-dark, .theme-light) .themed_ybUK7Z {
                background: hsl(from var(--hsl-background-shading) h s l / calc(var(--background-shading-percent) * 0.5));
            }";
        assert_eq!(header(clear_vision), Some(0x0000_0080));
        // A list that also names root boxes styles the bar it names.
        assert_eq!(header(".app_QbT-Jy, .themed_ybUK7Z { background: transparent !important; }"), Some(0));
        // A box the bar sits in that is not a root scope, a picture, or the Friends page's own header rule.
        assert_eq!(header(".container_ZTJWQo .container_ybUK7Z.themed_ybUK7Z { background-color: #ff0000; }"), None);
        assert_eq!(header(".container_ybUK7Z.themed_ybUK7Z { background: url('https://example.com/a.png'); }"), None);
        assert_eq!(header(".container_zrUwGA > .container_ybUK7Z { background-color: #ff0000; }"), None);
    }

    #[test]
    fn the_chat_takes_the_fill_a_theme_gives_it() {
        let resolved = |css: &str| compile_stylesheets(&[css], Theme::Darker);
        let chat = |css: &str| resolved(css).surfaces.chat_content_bg;
        assert_eq!(chat(".chatContent_z_gUBg { background: #ff0000; }"), Some(0xff00_00ff));
        assert_eq!(chat(".chatContent_z_gUBg { background: 0 0; }"), Some(0));
        assert_eq!(chat(".chatContent_z_gUBg { background: url('https://example.com/a.png'); }"), None);
        // Translucence-style list: the chat is cleared along with the root boxes, and the root boxes still are.
        let list = resolved(".bg_Fd0FEH, .chatContent_z_gUBg { background: transparent !important; }");
        assert_eq!(list.surfaces.chat_content_bg, Some(0));
        assert_eq!(list.layout, None);
        // An account panel in such a list is cleared by a shorthand without a colour.
        let panels = resolved(".app_QbT-Jy, .panels_pog62O { background: 0 0 !important; }");
        assert_eq!(panels.frame.panels.background, Some(0));
    }

    #[test]
    fn channel_names_take_the_colours_a_theme_gives_them() {
        let surfaces = |css: &str| compile_stylesheets(&[css], Theme::Darker).surfaces;
        // Dark+: the name at rest and selected, each as strong as official's own rule.
        let dark_plus = surfaces(
            ":root { --darkplus-sec: #bb86fc; --darkplus-links: #cdaef3; }
            .name_TNyK-N { color: var(--darkplus-sec); }
            .modeUnreadImportant_TNyK-N .name_TNyK-N, .modeSelected_TNyK-N .name_TNyK-N { color: var(--darkplus-links); }",
        );
        assert_eq!(dark_plus.channel_name_color, Some(0xbb86_fcff));
        assert_eq!(dark_plus.channel_name_selected_color, Some(0xcdae_f3ff));
        assert_eq!(dark_plus.channel_name_hover_color, None);
        // ClearVision: the hovered name, and the selected one through both of the row's classes.
        let clear_vision = surfaces(
            ".wrapper_TNyK-N:hover .name_TNyK-N { color: #ff0000; }
            .wrapper_TNyK-N.modeSelected_TNyK-N .name_TNyK-N { color: #00ff00; }",
        );
        assert_eq!(clear_vision.channel_name_hover_color, Some(0xff00_00ff));
        assert_eq!(clear_vision.channel_name_selected_color, Some(0x00ff_00ff));
        assert_eq!(clear_vision.channel_name_color, None);
        // An unread or muted name, a light theme's rule and a row box that is no root scope leave the names alone.
        let none = surfaces(
            ".modeMuted_TNyK-N .name_TNyK-N { color: #ff0000; }
            html.theme-light .name_TNyK-N { color: #ff0000; }
            .wrapper_TNyK-N .name_TNyK-N { color: #ff0000; }",
        );
        assert_eq!(
            (none.channel_name_color, none.channel_name_selected_color, none.channel_name_hover_color),
            (None, None, None)
        );
    }

    #[test]
    fn a_selected_dm_takes_the_fill_a_theme_gives_it() {
        let surfaces = |css: &str| compile_stylesheets(&[css], Theme::Darker).surfaces;
        // Dark+ fills the list item's own selected class; another theme its DM item class with a shorthand.
        let dark_plus = surfaces(":root { --darkplus-bg2: #302f2f; } .selected_nl_k3a { background-color: var(--darkplus-bg2); }");
        assert_eq!(dark_plus.dm_item_selected_bg, Some(0x302f_2fff));
        let shorthand = surfaces(
            ".interactiveSelected_zln_tS { background-color: transparent; }
            .interactiveSelected_zln_tS { background: rgba(0, 0, 0, 0.6) !important; }",
        );
        assert_eq!(shorthand.dm_item_selected_bg, Some(0x0000_0099));
        // ClearVision clears the item and paints its `::before`: the stock fill stays.
        let clear_vision = surfaces(
            ".interactive_zln_tS.interactiveSelected_zln_tS { background-color: rgba(0, 0, 0, 0); }
            .interactive_zln_tS.interactiveSelected_zln_tS::before { right: 0; background: #2780e6; }",
        );
        assert_eq!(clear_vision.dm_item_selected_bg, None);
    }

    #[test]
    fn a_message_card_takes_the_fill_corners_and_padding_a_theme_gives_it() {
        let card = |css: &str| compile_stylesheets(&[css], Theme::Darker).message_card;
        let dark_plus = card(
            ":root { --darkplus-bg2: #302f2f; }
            .contents_2i8Bfm .messageContent_2i8Bfm, .container_YUQhib {
                background-color: var(--darkplus-bg2); display: inline-block; max-width: 650px;
                width: fit-content; margin: 0; padding: 8px; border-radius: 15px;
            }",
        );
        assert_eq!(
            dark_plus,
            Some(crate::MessageCard { background: 0x302f_2fff, radius: 15., padding: [8.; 4], max_width: Some(650.) })
        );
        // No fill, a transparent one, or another list's text: no card.
        assert_eq!(card(".messageContent_2i8Bfm { padding: 8px; border-radius: 15px; }"), None);
        assert_eq!(card(".messageContent_2i8Bfm { background: transparent; }"), None);
        assert_eq!(card(".searchResult_N3Anbl .messageContent_2i8Bfm { background: #ff0000; }"), None);
    }

    #[test]
    fn the_composer_takes_the_fills_a_theme_gives_it() {
        let surfaces = |css: &str| compile_stylesheets(&[css], Theme::Darker).surfaces;
        // Dark+: a clear box around a filled text area, both behind the form's class.
        let dark_plus = surfaces(
            ":root { --darkplus-bg2: #302f2f; }
            .form_z_gUBg .channelTextArea_z_gUBg { background-color: transparent; }
            .form_z_gUBg .channelTextArea_z_gUBg .scrollableContainer_2x8-Qn { background-color: var(--darkplus-bg2); }",
        );
        assert_eq!(dark_plus.composer_bg, Some(0));
        assert_eq!(dark_plus.composer_inner_bg, Some(0x302f_2fff));
        // Translucence: the box's other class with a shorthand fill, the text area cleared with `0 0`.
        let translucence = surfaces(
            ".channelTextArea_2x8-Qn { background: hsla(0, 0%, 100%, 0.165); }
            .scrollableContainer_2x8-Qn { background: 0 0 !important; }",
        );
        assert_eq!(translucence.composer_bg, Some(0xffff_ff2a));
        assert_eq!(translucence.composer_inner_bg, Some(0));
        // A picture is no fill, and another form's text area is not the chat's.
        let none = surfaces(
            ".channelTextArea_z_gUBg { background: url(x.png); }
            .form_Y3zKpb .scrollableContainer_2x8-Qn { background-color: #ff0000; }",
        );
        assert_eq!((none.composer_bg, none.composer_inner_bg), (None, None));
    }

    #[test]
    fn message_timestamps_take_the_colour_a_theme_gives_them() {
        let surfaces = |css: &str| compile_stylesheets(&[css], Theme::Darker).surfaces;
        // Dark+: three classes, as strong as official's hover rule.
        let dark_plus = surfaces(".visual-refresh .cozy_2i8Bfm .timestamp_2i8Bfm { color: #bb86fc; }");
        assert_eq!(dark_plus.timestamp_color, Some(0xbb86_fcff));
        assert_eq!(dark_plus.timestamp_alt_color, Some(0xbb86_fcff));
        // Translucence: two classes reach the header only; its own rule for the hover time takes that.
        let translucence = surfaces(
            ".wrapper_2i8Bfm .timestamp_2i8Bfm { color: #ff0000; }
            .wrapper_2i8Bfm .timestamp_2i8Bfm.alt_2i8Bfm { color: #00ff00; }",
        );
        assert_eq!(translucence.timestamp_color, Some(0xff00_00ff));
        assert_eq!(translucence.timestamp_alt_color, Some(0x00ff_00ff));
        // A lone class loses to official's rules unless it is `!important`.
        let lone = surfaces(".timestamp_2i8Bfm { color: #ff0000; }");
        assert_eq!((lone.timestamp_color, lone.timestamp_alt_color), (None, None));
        let important = surfaces(".timestamp_2i8Bfm { color: #cccccc !important; }");
        assert_eq!(important.timestamp_color, Some(0xcccc_ccff));
        assert_eq!(important.timestamp_alt_color, Some(0xcccc_ccff));
        // A compact rule reaches compact messages only; search results and a light theme's rule leave them alone.
        let compact = surfaces(".compact_2i8Bfm .timestamp_2i8Bfm { color: #ff0000; }");
        assert_eq!((compact.timestamp_color, compact.timestamp_alt_color), (None, None));
        assert_eq!(compact.timestamp_compact_color, Some(0xff00_00ff));
        assert_eq!(dark_plus.timestamp_compact_color, None);
        assert_eq!(important.timestamp_compact_color, Some(0xcccc_ccff));
        let none = surfaces(
            ".searchResult_N3Anbl .cozy_2i8Bfm .timestamp_2i8Bfm { color: #ff0000; }
            .theme-light .cozy_2i8Bfm .timestamp_2i8Bfm { color: #ff0000; }",
        );
        assert_eq!((none.timestamp_color, none.timestamp_alt_color), (None, None));
    }

    #[test]
    fn message_timestamps_can_be_hidden() {
        for css in [
            "time { display: none }",
            "[class^=\"timestamp_\"] { display: none }",
            "[class*='timestamp'] { display: none !important; }",
            "span[class*=\"timestamp_\"] { display: none; }",
            ".timestamp_2i8Bfm { display: none !important; }",
            ".timestamp_2i8Bfm { color: transparent !important; }",
            "[class*=\"timestamp_\"] { opacity: 0 }",
        ] {
            let found = compile_stylesheets(&[css], Theme::Darker).surfaces;
            assert_eq!(
                (found.timestamp_color, found.timestamp_alt_color, found.timestamp_compact_color),
                (Some(0), Some(0), Some(0)),
                "{css}"
            );
        }
        for css in [
            "[class^=\"timestampInline\"] { display: none }",
            "[data-class=\"timestamp_\"] { display: none }",
            ".searchResult_N3Anbl time { display: none }",
            ".timestamp_2i8Bfm { display: inline; }",
        ] {
            let found = compile_stylesheets(&[css], Theme::Darker).surfaces;
            assert_eq!(found.timestamp_color, None, "{css}");
        }
    }

    #[test]
    fn legacy_background_names_leave_the_window_fill_stock() {
        // Dark Matter's legacy block: the official client reads neither name for its window boxes.
        let css = ":root { --background-solid: #161921; }
            :not(div[class*=\"userProfile\"][class*=\"unThemed\"]).theme-dark {
                --background-secondary-alt: var(--background-solid);
                --background-tertiary: var(--background-solid);
            }";
        let resolved = compile_stylesheets(&[css], Theme::Darker);
        assert_eq!(resolved.tokens.get("--background-base-lowest"), None);
        assert_eq!(resolved.tokens.get("--app-frame-background"), None);
        assert_eq!(resolved.tokens.get("--background-secondary-alt"), Some(&0x1619_21ff));
    }

    #[test]
    fn a_wallpaper_shows_only_where_the_boxes_above_it_let_the_window_through() {
        let shown = |css: &str| compile_stylesheets(&[css], Theme::Darker).background.image_url;
        let url = Some("https://example.com/a.png".to_owned());
        // Dark Matter: on `body`, with `#app-mount` cleared but `.app_QbT-Jy` and `.bg_Fd0FEH` filled as official
        // fills them.
        let dark_matter = ":root { --background-image: url('https://example.com/a.png'); }
            body { background: var(--background-image) center/cover no-repeat; }
            #app-mount { background-color: transparent; }";
        assert_eq!(shown(dark_matter), None);
        // Translucence: on `#app-mount`, every box above it cleared (`.app_YRXZu0` has no fill of its own).
        let translucence = ":root { --app-bg: url('https://example.com/a.png') center/cover; }
            body, .app_QbT-Jy, .bg_Fd0FEH { background-color: transparent; }
            .appMount_gEkNtR { background: var(--app-bg) !important; }";
        assert_eq!(shown(translucence), url);
        // A translucent box above still lets it through; an opaque one does not.
        let tinted = format!("{translucence} .app_QbT-Jy {{ background-color: rgba(0, 0, 0, 0.5); }}");
        assert_eq!(shown(&tinted), url);
        let covered = format!("{translucence} .app_QbT-Jy {{ background: #000; }}");
        assert_eq!(shown(&covered), None);
        // ClearVision: on the top box, through the attribute form too.
        assert_eq!(shown(".bg_Fd0FEH { background: url('https://example.com/a.png') center/cover; }"), url);
        assert_eq!(shown("[class*=\"bg_\"] { background-image: url('https://example.com/a.png'); }"), url);
        // Frosted Glass: its reader and the boxes it clears go by their old names.
        let frosted = ":root { --background-image: url('https://example.com/a.png'); }
            #app-mount .bg__960e4 { background: var(--background-image); }
            .app__160d8, .appMount__51fd7, body { background: transparent; }
            .container-2cd8Mz { background: var(--background-image); }";
        assert_eq!(shown(frosted), url);
        // A reader with an old name no class is known for leaves the wallpaper out.
        let unknown = ":root { --background-image: url('https://example.com/a.png'); }
            .chat_z_gUBg .base__01234 { background: var(--background-image); }
            .card-2cd8Mz { background: var(--background-image); }";
        assert_eq!(shown(unknown), None);
        // A live rule off the boxes that reads the variable keeps it as the wallpaper.
        let read = ":root { --background-image: url('https://example.com/a.png'); }
            .chat_z_gUBg { background: var(--background-image); }";
        assert_eq!(shown(read), url);
        assert!(!super::names_a_retired_class(".theme-darker .visual-refresh .bg_Fd0FEH .app_QbT-Jy"));
        assert!(super::names_a_retired_class("body .base__01234::before"));
    }

    #[test]
    fn old_names_count_by_theme() {
        let old = ".chat_f75fb0 { background-color: #102030; & .form_f75fb0 { background-color: #203040; } }";
        let today = ".guilds_pog62O, .sidebar_pog62O, .panels_pog62O { background-color: #304050; }";
        let chat = |themes: &[&[&str]]| super::compile_themes(themes, Theme::Darker).surfaces.chat_bg;
        assert_eq!(chat(&[&[old]]), Some(0x1020_30ff));
        // In a theme of today the rule is a leftover, whichever of its sheets has it.
        assert_eq!(chat(&[&[today, old]]), None);
        // Another theme beside it does not matter.
        assert_eq!(chat(&[&[today], &[old]]), Some(0x1020_30ff));
        assert_eq!(chat(&[&[old], &[today, today]]), Some(0x1020_30ff));
    }

    #[test]
    fn a_theme_in_old_class_names_compiles_as_one_in_todays() {
        let theme = |names: [&str; 14]| {
            let [app, bg, sidebar, chat, content, header, themed, members, ..] = names;
            let [.., message, text, time, icon, item, column] = names;
            let css = format!(
                ".{app} {{ background: url('https://example.com/a.png') center/cover; }}
                /* the box above */ .visual-refresh .{bg} {{ background-color: transparent; }}
                #app-mount :is(.visual-refresh, .theme-dark) .{sidebar}, .{chat} {{ background-color: #102030; }}
                .{chat} .{content}, .{members} {{ background: #203040 !important; }}
                .{header}.{themed} {{ background-color: #304050; }}
                .{members} {{ border-radius: 9px; &::before {{ content: \"Members\"; color: #405060; }} }}
                .theme-dark .{message}.{text} .{time} {{ color: #506070; }}
                .{icon} svg {{ color: #607080; }}
                .{column} {{ .{sidebar} {{ border-radius: 5px; }} }}
                .{item}:hover {{ background-color: #708090; }}"
            );
            compile_stylesheets(&[&css], Theme::Darker)
        };
        let today = theme([
            "app_QbT-Jy",
            "bg_Fd0FEH",
            "sidebarList_pog62O",
            "chat_z_gUBg",
            "chatContent_z_gUBg",
            "container_ybUK7Z",
            "themed_ybUK7Z",
            "container_86es0b",
            "wrapper_2i8Bfm",
            "cozy_2i8Bfm",
            "timestamp_2i8Bfm",
            "iconWrapper_ybUK7Z",
            "channel_zln_tS",
            "sidebar_pog62O",
        ]);
        assert_eq!(today.background.image_url.as_deref(), Some("https://example.com/a.png"));
        assert_eq!(today.surfaces.timestamp_color, Some(0x5060_70ff));
        assert_eq!(today.icons.header_bar, Some(0x6070_80ff));
        assert_eq!(today.frame.sidebar_list.radius, Some(5.));
        assert_eq!(today.diagnostics.unsupported_rules, 0);
        let old = theme([
            "app__160d8",
            "bg__960e4",
            "sidebarList_c48ade",
            "chat_f75fb0",
            "chatContent_f75fb0",
            "container__9293f",
            "themed__9293f",
            "container_c8ffbb",
            "wrapper_c19a55",
            "cozy_c19a55",
            "timestamp_c19a55",
            "iconWrapper__9293f",
            "channel__972a0",
            "sidebar_c48ade",
        ]);
        assert_eq!(old, today);
        // The same words with the hashes of other parts reach none of these.
        let other = theme([
            "app__01234",
            "bg_67c5da",
            "sidebarList",
            "chat__01234",
            "chatContent",
            "container_a4d4d9",
            "themed__01234",
            "container_a4d4d9",
            "wrapper__01234",
            "cozy__01234",
            "timestamp__01234",
            "iconWrapper__01234",
            "channel__01234",
            "sidebar__01234",
        ]);
        assert_eq!(other.background.image_url, None);
        assert_eq!((other.surfaces, other.frame, other.icons), Default::default());
        assert_eq!(other.diagnostics.matched_rules, 0);
    }

    #[test]
    fn the_window_takes_the_colour_a_theme_gives_its_topmost_background_box() {
        let fill = |css: &str| compile_stylesheets(&[css], Theme::Darker).background.fill;
        // midnight's colour rule, then system24's own over it.
        let midnight = ":root { --colors: on; }
            body { --bg-3: #1d1d1d; --background-base-low: #141414; --app-frame-background: var(--bg-3); }
            @container body style(--colors: on) { .bg_Fd0FEH { background: var(--bg-3); } }";
        assert_eq!(fill(midnight), Some(0x1d1d_1dff));
        let system24 =
            format!("{midnight} .bg_Fd0FEH {{ background: var(--background-base-low); }}");
        assert_eq!(fill(&system24), Some(0x1414_14ff));
        // midnight's `--remove-bg-layer` clears the box, and official's fill of the one under it shows.
        let cleared = format!("{system24} .bg_Fd0FEH {{ background: transparent !important; }}");
        assert_eq!(fill(&cleared), None);
        assert_eq!(
            fill(&format!("{cleared} .app_QbT-Jy {{ background: #202020; }}")),
            Some(0x2020_20ff)
        );
        // Under official's own fill a theme's colour stays hidden, and a translucent one is not the window's colour.
        assert_eq!(fill("body { background: #202020; }"), None);
        assert_eq!(
            fill(".bg_Fd0FEH { background-color: rgba(32, 32, 32, 0.5); }"),
            None
        );
        assert_eq!(fill(":root { --background-base-lowest: #202020; }"), None);
    }

    #[test]
    fn a_picture_on_a_body_before_that_covers_the_window_shows_under_the_app() {
        let shown = |css: &str| compile_stylesheets(&[css], Theme::Darker).background.image_url;
        let url = Some("https://example.com/a.png".to_owned());
        // BasicBackground: the box and its picture in two rules, every box above it cleared or translucent.
        let basic = r#":root { --background_v: url('https://example.com/a.png'); }
            body:has(#app-mount)::before, body:has(#app-mount)::after {
                content: ""; position: fixed; top: 0; left: 0; right: 0; bottom: 0; pointer-events: none; z-index: -1;
            }
            body:has(#app-mount)::before { background: var(--background_v) center/cover; }
            body, .app_QbT-Jy, .bg_Fd0FEH { background: transparent; }
            .appMount_gEkNtR { background: rgba(0, 0, 0, 0.15); }"#;
        assert_eq!(shown(basic), url);
        // `.bg_Fd0FEH` filled as official fills it hides the picture.
        assert_eq!(shown(&basic.replace("body, .app_QbT-Jy, .bg_Fd0FEH", "body, .app_QbT-Jy")), None);
        // Without `content` there is no box.
        assert_eq!(shown(&basic.replace(r#"content: "";"#, "")), None);
        // A greeting label is not the window.
        let label = "body:before { content: 'Hi'; position: absolute; top: 0; left: 52%; }
            html.theme-dark body:before { background: url('https://example.com/a.png'); }
            body, .appMount_gEkNtR, .app_QbT-Jy, .bg_Fd0FEH { background: transparent; }";
        assert_eq!(shown(label), None);
        // `inset: 0` covers it; a positive `z-index` lifts it over the app.
        let inset = label.replace("position: absolute; top: 0; left: 52%;", "position: fixed; inset: 0;");
        assert_eq!(shown(&inset), url);
        assert_eq!(shown(&inset.replace("inset: 0;", "inset: 0; z-index: 2;")), None);
    }

    /// A theme with a picture on `#app-mount` and every box over it cleared, and `more`.
    fn over_a_picture(more: &str) -> super::ResolvedTheme {
        let css = format!(
            "#app-mount {{ background: url('https://example.com/a.png') center/cover; }}
            body, .app_QbT-Jy, .bg_Fd0FEH {{ background: transparent; }}
            {more}"
        );
        compile_stylesheets(&[&css], Theme::Darker)
    }

    #[test]
    fn fills_between_a_picture_and_the_panels_lie_over_the_picture() {
        let shading = |more: &str| {
            let background = over_a_picture(more).background;
            assert_eq!(background.image_url.as_deref(), Some("https://example.com/a.png"), "{more}");
            background.shading
        };
        assert_eq!(shading(""), None);
        // New Rem: a sheet on `.layers_QbT-Jy` and one on the base layer, stronger than official's two classes.
        assert_eq!(shading(".layers_QbT-Jy { background: rgba(0, 0, 0, 0.65); }"), Some(0x0000_00a6));
        assert_eq!(
            shading(
                ".layers_QbT-Jy { background: rgba(0, 0, 0, 0.65); }
                #app-mount .layer_Fd0FEH { background-color: rgba(0, 0, 0, 0.15); }"
            ),
            Some(0x0000_00b3)
        );
        // The upper box's colour comes out over the lower one's.
        assert_eq!(
            shading(
                ".app_QbT-Jy { background: rgba(255, 0, 0, 0.5) !important; }
                .bg_Fd0FEH { background: rgba(0, 0, 255, 0.5) !important; }"
            ),
            Some(0x5500_aac0)
        );
        // Official clears the base layer with two classes, so one is not enough without `!important`.
        assert_eq!(shading(".layer_Fd0FEH { background: #000; }"), None);
        assert_eq!(shading(".layer_Fd0FEH { background: rgba(0, 0, 0, 0.5) !important; }"), Some(0x0000_0080));
        // The cascade and the variables decide which fill a box has.
        assert_eq!(
            shading(
                ":root { --sheet: rgba(0, 0, 0, 0.3); }
                #app-mount .layers_Fd0FEH { background: var(--sheet); }
                .layers_QbT-Jy { background: rgba(255, 255, 255, 0.9); }"
            ),
            Some(0x0000_004d)
        );
        // `body` is under the picture, and so is the colour of the picture's own box.
        assert_eq!(shading("body { background: rgba(0, 0, 0, 0.6) !important; }"), None);
        assert_eq!(shading("#app-mount { background-color: rgba(0, 0, 0, 0.6); }"), None);
        // New Rem as it is written, in the names of an older build.
        let old = "#app-mount .bg__960e4 { background: url('https://example.com/a.png'); }
            .app__160d8 { background: transparent; }
            .layers__160d8 { background: rgba(0, 0, 0, 0.65); }
            #app-mount .layer__960e4 { background-color: rgba(0, 0, 0, 0.15); }";
        assert_eq!(compile_stylesheets(&[old], Theme::Darker).background.shading, Some(0x0000_00b3));
        // An opaque fill hides the picture, and the window has its colour.
        let solid = over_a_picture(".layers_QbT-Jy { background: #191919; }").background;
        assert_eq!((solid.image_url, solid.fill), (None, Some(0x1919_19ff)));
        // A layer next to another one is not the main window's.
        assert_eq!(shading(".layer_Fd0FEH + .layer_Fd0FEH { background: rgba(0, 0, 0, 0.8); }"), None);
        // A flat gradient in front of the picture is a sheet too.
        let flat = "linear-gradient(rgba(0, 0, 0, 0.4), rgba(0, 0, 0, 0.4)), url('https://example.com/a.png')";
        assert_eq!(shading(&format!("#app-mount {{ background: {flat}; }}")), Some(0x0000_0066));
    }

    #[test]
    fn a_box_a_theme_makes_over_the_picture_counts_when_it_covers_the_window() {
        let shading = |more: &str| over_a_picture(more).background.shading;
        let frosted = "#app-mount .app_QbT-Jy::before { content: ''; position: absolute; inset: 20px;
            background: rgba(0, 0, 0, 0.5); }";
        assert_eq!(shading(frosted), Some(0x0000_0080));
        assert_eq!(shading(&frosted.replace("content: '';", "")), None);
        assert_eq!(shading(&frosted.replace("inset: 20px", "inset: 0 50% 0 0")), None);
        assert_eq!(shading(&frosted.replace("inset: 20px", "inset: 0; opacity: 0.5")), Some(0x0000_0040));
        // An `::after` lies over the panels, unless it is moved under them.
        let after = frosted.replace("::before", "::after");
        assert_eq!(shading(&after), None);
        // ClearVision floods the box with an inset shadow; a plain inset shadow only darkens its edges.
        let flood = "#app-mount .app_QbT-Jy { box-shadow: inset 0 0 0 100vmax rgba(0, 0, 0, 0.6); }";
        assert_eq!(shading(flood), Some(0x0000_0099));
        assert_eq!(shading(&flood.replace("100vmax", "2px")), None);
    }

    #[test]
    fn a_blur_over_the_picture_blurs_it() {
        let blur = |more: &str| over_a_picture(more).background.blur_px;
        let glass = "#app-mount .app_QbT-Jy::before { content: ''; position: absolute; inset: 0;
            backdrop-filter: blur(5px); }";
        assert_eq!(blur(glass), 5.);
        assert_eq!(blur(&glass.replace("backdrop-filter: ", "-webkit-backdrop-filter: saturate(2) ")), 5.);
        assert_eq!(blur(&glass.replace("inset: 0", "top: 0; left: 0; width: 50px; height: 50px")), 0.);
        // Under the picture it blurs nothing.
        assert_eq!(blur("body { backdrop-filter: blur(5px); }"), 0.);
    }

    #[test]
    fn a_picture_on_a_translucent_box_shows_what_is_under_it() {
        // Neutron: the picture at half on `.bg_Fd0FEH`, over a dark `body`.
        let shading = |body: &str| {
            let css = format!(
                "body {{ background: {body}; }} #app-mount, .app_QbT-Jy {{ background: transparent; }}
                .bg_Fd0FEH {{ background: url('https://example.com/a.png'); opacity: .5; }}"
            );
            compile_stylesheets(&[&css], Theme::Darker).background.shading
        };
        assert_eq!(shading("#200000"), Some(0x2000_0080));
        let window = Theme::Darker.color("--background-base-lowest");
        assert_eq!(shading("transparent"), Some((window & !0xff) | 0x80));
    }

    #[test]
    fn channel_rows_take_the_fills_a_theme_gives_them() {
        let fills = |css: &str| {
            let surfaces = compile_stylesheets(&[css], Theme::Darker).surfaces;
            let of = |fills: crate::layout::RowFills| [fills.rest, fills.hover, fills.selected];
            (of(surfaces.channel_link), of(surfaces.channel_row))
        };
        let none = [None; 3];
        // New Rem: as strong as official's own rules (f4b2f93f).
        assert_eq!(
            fills(
                ".wrapper_TNyK-N:hover .link_TNyK-N { background-color: rgba(0, 0, 0, 0.5); }
                .modeSelected_TNyK-N .link_TNyK-N, .modeSelected_TNyK-N:hover .link_TNyK-N { background: #61a5d8; }"
            ),
            ([None, Some(0x0000_0080), Some(0x61a5_d8ff)], none)
        );
        // GGO Kirito: the row behind the link is filled, and the link cleared in every state.
        assert_eq!(
            fills(
                "#app-mount .containerDefault_Wx6SnQ .wrapper_TNyK-N { background-color: #111111; }
                #app-mount .containerDefault_Wx6SnQ .wrapper_TNyK-N .link_TNyK-N { background-color: transparent; }
                #app-mount .containerDefault_Wx6SnQ .wrapper_TNyK-N:hover,
                #app-mount .containerDefault_Wx6SnQ.selected_Wx6SnQ .wrapper_TNyK-N { background-color: #222222; }"
            ),
            ([Some(0); 3], [Some(0x1111_11ff), Some(0x2222_22ff), Some(0x2222_22ff)])
        );
        // A rule weaker than official's reaches only the row at rest.
        assert_eq!(fills(".link_TNyK-N { background: #333333; }"), ([Some(0x3333_33ff), None, None], none));
        assert_eq!(fills(".link_TNyK-N { background: #333333 !important; }"), ([Some(0x3333_33ff); 3], none));
        // A selection painted on the link's `::before` or with a gradient is not drawn, so the stock fill stays.
        let mark = ".modeSelected_TNyK-N .link_TNyK-N { background: transparent; }
            .modeSelected_TNyK-N .link_TNyK-N::before { background: #ff0000; }";
        assert_eq!(fills(mark), (none, none));
        assert_eq!(fills(&mark.replace("transparent", "#444444")), ([None, None, Some(0x4444_44ff)], none));
        let gradient = ":root { --fill: linear-gradient(#000000, #ffffff); }
            .modeSelected_TNyK-N .link_TNyK-N { background: var(--fill); }";
        assert_eq!(fills(gradient), (none, none));
        // Threads, muted rows and rows somewhere else are no channel's row.
        assert_eq!(
            fills(
                ".typeThread_TNyK-N .link_TNyK-N, .modeMuted_TNyK-N .link_TNyK-N, .menu_M3qk4j .link_TNyK-N,
                .wrapper_TNyK-N .link_TNyK-N:active { background: #ff0000 !important; }"
            ),
            (none, none)
        );
    }

    #[test]
    fn headings_and_dates_take_the_box_a_theme_fills() {
        let surfaces = compile_stylesheets(
            &["#app-mount .membersGroup_86es0b { background-color: #640000; border-radius: 8px; height: 20px;
                padding: 0 0 0 10px; margin: 15px 8px 0 16px; }
            #app-mount .containerDefault_yOdhm_ { background: #640000; border-radius: 10px; }
            #app-mount .divider_4TfzT5 .content_4TfzT5 { padding: 5px 8px; color: white; background: #61a5d8; }"],
            Theme::Darker,
        )
        .surfaces;
        let group = surfaces.member_group_box.unwrap();
        assert_eq!((group.background, group.radius, group.height), (0x6400_00ff, Some(8.), Some(20.)));
        assert_eq!((group.margin, group.padding), ([15., 8., 16.], [Some(0.), Some(10.)]));
        let category = surfaces.category_box.unwrap();
        assert_eq!((category.background, category.radius), (0x6400_00ff, Some(10.)));
        let date = surfaces.date_box.unwrap();
        assert_eq!((date.background, date.color, date.padding), (0x61a5_d8ff, Some(0xffff_ffff), [Some(5.), Some(8.)]));
        assert_eq!(surfaces.date_box_unread, Some(date));
        // Official's colour for the date over unread messages is stronger than one class.
        let dates = |css: &str| {
            let surfaces = compile_stylesheets(&[css], Theme::Darker).surfaces;
            [surfaces.date_box, surfaces.date_box_unread].map(|date| date.map(|date| (date.background, date.color)))
        };
        let label = ".content_4TfzT5 { color: white; background: #61a5d8; }";
        assert_eq!(dates(label), [Some((0x61a5_d8ff, Some(0xffff_ffff))), Some((0x61a5_d8ff, None))]);
        // Old Akame: a box of its own.
        assert_eq!(
            dates(&format!("{label} .isUnread_4TfzT5 .content_4TfzT5 {{ color: black; background: #9b2742; }}")),
            [Some((0x61a5_d8ff, Some(0xffff_ffff))), Some((0x9b27_42ff, Some(0x0000_00ff)))]
        );
        // A cleared box keeps the stock look.
        let clear = compile_stylesheets(&[".content_4TfzT5 { background: transparent; }"], Theme::Darker).surfaces;
        assert_eq!(clear, Default::default());
    }

    #[test]
    fn a_cleared_member_list_lets_a_wallpaper_through() {
        let members = |css: &str| over_a_picture(css).surfaces.members_bg;
        let cleared = ".container_86es0b, .members_86es0b { background: transparent; }";
        assert_eq!(members(cleared), Some(0));
        // Without a wallpaper the stock colour stays.
        assert_eq!(compile_stylesheets(&[cleared], Theme::Darker).surfaces.members_bg, None);
        // Official fills `.members_86es0b` as well, so clearing the outer box alone shows nothing new.
        assert_eq!(members(".container_86es0b { background: transparent; }"), None);
        // ClearVision: the outer box is clear, the inner one tinted.
        let tinted = ".container_86es0b { background: none; } .members_86es0b { background: rgba(0, 0, 0, 0.3); }";
        assert_eq!(members(tinted), Some(0x0000_004d));
    }

    #[test]
    fn a_transparent_root_background_does_not_hide_the_wallpaper_layer() {
        // Midnight's `background-image.css` and the end of its `main.css`.
        let css = r#"
body { --background-image: on; --background-image-url: url('https://example.com/iceland.jpg'); }
@container body style(--background-image: on) {
    #app-mount .bg_Fd0FEH { background: var(--background-image-url); background-size: cover; }
}
.app_QbT-Jy, #app-mount, body { background: transparent !important; }
"#;
        let res = compile_stylesheets(&[css], Theme::Darker);
        assert_eq!(
            res.background.image_url.as_deref(),
            Some("https://example.com/iceland.jpg")
        );
        let off = css.replacen("--background-image: on", "--background-image: off", 1);
        assert!(
            !compile_stylesheets(&[&off], Theme::Darker)
                .background
                .is_active()
        );
    }

    #[test]
    fn universal_selectors_set_window_vars_with_css_precedence() {
        let css = r#"
:root { --radius-lg: 16px; --radius-sm: 8px; --radius-xs: 4px; }
html { --radius-xs: 2px !important; }
body { --radius-sm: 10px; }
*::before, *::after { --custom-pseudo: 7px; }
*:not(.wrapper_XpIUHy) {
    --radius-lg: 0px !important;
    --radius-sm: 0px;
}
* { --radius-lg: 12px; }
"#;
        let res = compile_stylesheets(&[css], Theme::Darker);
        // `!important` on `*:not(...)` beats later non-important `*`.
        assert_eq!(res.vars.get("--radius-lg").map(String::as_str), Some("0px"));
        // Universal selector beats `body` and `:root`.
        assert_eq!(res.vars.get("--radius-sm").map(String::as_str), Some("0px"));
        // `html` `!important` beats `:root` non-important on root scope.
        assert_eq!(res.vars.get("--radius-xs").map(String::as_str), Some("2px"));
        // `*::before, *::after` custom properties are preserved.
        assert_eq!(res.vars.get("--custom-pseudo").map(String::as_str), Some("7px"));
    }

    #[test]
    fn compound_container_style_and_unrounding_respects_round_pfp_toggle() {
        let base = r#"
body {
    --gap: 12px;
    --unrounding: on;
    --round-pfp: off;
}
.guilds_pog62O { margin-right: var(--gap); border-radius: var(--radius-lg); }
@container body style(--unrounding: on) {
    *::before, *::after, *:not(.wrapper_XpIUHy):not(.avatar_2i8Bfm) {
        border-radius: 0 !important;
        --radius-xs: 0px !important;
        --radius-sm: 0px !important;
        --radius-md: 0px !important;
        --radius-lg: 0px !important;
        --radius-round: 0px !important;
    }
    .svg_hqZPsU > mask { display: none; }
}
@container body style(--round-pfp: off) and style(--unrounding: on) {
    .wrapper_XpIUHy > svg > foreignObject,
    .svg_SZ8p4i > foreignObject { mask: none !important; }
    .avatar_2i8Bfm { border-radius: 0 !important; }
    .svg_XpIUHy > rect { display: none; }
}
"#;
        let square = compile_stylesheets(&[base], Theme::Darker);
        assert_eq!(square.layout.unwrap().radius, 0.);
        assert_eq!(square.radii.xs, Some(0.));
        assert_eq!(square.radii.sm, Some(0.));
        assert_eq!(square.radii.md, Some(0.));
        assert_eq!(square.radii.lg, Some(0.));
        assert_eq!(square.radii.avatar, Some(0.));
        assert_eq!(square.radii.rail_icon, Some(0.));
        assert!(square.radii.square_status);
        assert!(square.radii.uncut_party_avatars);
        // The important rule reaches the corners no `--radius-*` token sizes too.
        assert_eq!(square.radii.universal, Some(0.));
        assert_eq!(
            [2., 8., 10., 9999.].map(|stock| square.radii.corner(stock)),
            [0.; 4]
        );
        // Without it a token rounds only the corners of its own length.
        let tokens = compile_stylesheets(&["body { --radius-sm: 2px; }"], Theme::Darker);
        assert_eq!(tokens.radii.universal, None);
        assert_eq!(
            [4., 8., 10.].map(|stock| tokens.radii.corner(stock)),
            [4., 2., 10.]
        );

        // Switching `--round-pfp: on` keeps panels/rail square but leaves avatars & status round.
        let round_pfp = compile_stylesheets(&[base, "body { --round-pfp: on; }"], Theme::Darker);
        assert_eq!(round_pfp.layout.unwrap().radius, 0.);
        assert_eq!(round_pfp.radii.rail_icon, Some(0.));
        assert_eq!(round_pfp.radii.avatar, None);
        assert!(!round_pfp.radii.square_status);
        assert!(!round_pfp.radii.uncut_party_avatars);
    }

    #[test]
    fn font_face_orders_basic_latin_before_non_latin_subsets_and_reads_body_weight() {
        let css = r#"
@font-face {
    font-family: 'Test Mono';
    font-style: normal;
    font-weight: 400;
    src: url('https://example.com/cyrillic.woff2') format('woff2');
    unicode-range: U+0301, U+0400-045F;
}
@font-face {
    font-family: 'Test Mono';
    font-style: normal;
    font-weight: 400;
    src: url('https://example.com/latin-ext.woff2') format('woff2');
    unicode-range: U+0100-02BA, U+20AC;
}
@font-face {
    font-family: 'Test Mono';
    font-style: normal;
    font-weight: 400;
    src: url('https://example.com/latin.woff2') format('woff2');
    unicode-range: U+0000-00FF, U+0131;
}
body {
    --font: 'Test Mono';
    font-weight: 300;
}
"#;
        let res = compile_stylesheets(&[css], Theme::Darker);
        assert_eq!(res.ui_font.as_deref(), Some("Test Mono"));
        assert_eq!(res.ui_font_weight, Some(300));
        let urls: Vec<&str> = res.font_faces.iter().map(|f| f.url.as_str()).collect();
        assert_eq!(
            urls,
            vec![
                "https://example.com/latin.woff2",
                "https://example.com/cyrillic.woff2",
                "https://example.com/latin-ext.woff2",
            ]
        );
        assert!(res.font_faces[0].covers_basic_latin);
        assert!(!res.font_faces[1].covers_basic_latin);
        assert!(!res.font_faces[2].covers_basic_latin);
    }

    #[test]
    fn builtin_discord_font_before_fallbacks_keeps_builtin_ui_and_code_fonts() {
        // Midnight-style empty `--code-font: ''` falls through to `'gg mono'` before fallbacks.
        let midnight = r#"
body {
    --font: 'figtree';
    --code-font: '';
    --font-primary: var(--font), 'gg sans', 'Noto Sans', 'Helvetica Neue', Helvetica, Arial, sans-serif;
    --font-display: var(--font), 'gg sans', 'Noto Sans', 'Helvetica Neue', Helvetica, Arial, sans-serif;
    --font-code: var(--code-font), 'gg mono', 'Source Code Pro', Consolas, Monaco, monospace;
}
"#;
        let res = compile_stylesheets(&[midnight], Theme::Darker);
        assert_eq!(res.ui_font.as_deref(), Some("figtree"));
        assert_eq!(res.code_font, None);

        // Same rule for UI font: empty `--font: ''` hits `'gg sans'` before any fallback family.
        let default_ui = r#"
body {
    --font: '';
    --font-primary: var(--font), 'gg sans', 'Inter', sans-serif;
    --font-display: 'Playfair Display', 'gg sans', sans-serif;
}
"#;
        let res = compile_stylesheets(&[default_ui], Theme::Darker);
        assert_eq!(res.ui_font, None);

        // A custom font placed before `'gg mono'` / `'gg sans'` still overrides the built-in font.
        let custom = r#"
body {
    --font-primary: 'DM Mono', 'gg sans', sans-serif;
    --font-code: Consolas, 'gg mono', 'Source Code Pro', monospace;
}
"#;
        let res = compile_stylesheets(&[custom], Theme::Darker);
        assert_eq!(res.ui_font.as_deref(), Some("DM Mono"));
        assert_eq!(res.code_font.as_deref(), Some("Consolas"));
    }

    #[test]
    fn rail_width_scroller_padding_and_panel_labels_are_extracted() {
        let css = r#"
:root { --custom-guild-list-padding: 12px; }
body {
    --gap: 12px;
    --border-thickness: 2px;
    --custom-guild-list-width: calc(var(--guildbar-avatar-size) + var(--custom-guild-list-padding) * 2 + var(--border-thickness) * 2);
    --panel-labels: on;
    --label-color: #999999;
    --label-hover-color: #cc88ff;
    --label-font-weight: 500;
    --background-base-low: #141414;
}
.guilds_pog62O { margin-right: var(--gap); }
.scroller_5dqHTG {
    padding-top: var(--custom-guild-list-padding) !important;
    padding-bottom: var(--custom-guild-list-padding);
}
@container body style(--panel-labels: on) {
    .guilds_pog62O,
    .sidebarList_pog62O,
    .subtitleContainer_z_gUBg,
    .messagesWrapper_8AE1Qq,
    .channelTextArea_z_gUBg,
    .container_86es0b,
    .panels_pog62O {
        &::after {
            display: block;
            color: var(--label-color);
            font-weight: var(--label-font-weight);
            top: -10px;
            left: 8px;
            background-color: var(--background-base-low);
            padding: 0 4px;
            font-size: 16px;
        }
        &:hover::after {
            color: var(--label-hover-color);
        }
    }
    .guilds_pog62O::after { content: 'nav'; }
    .sidebarList_pog62O::after { content: 'channels'; }
    .subtitleContainer_z_gUBg::after { content: 'channel'; }
    .messagesWrapper_8AE1Qq::after { content: 'chat'; }
    .channelTextArea_z_gUBg::after { content: 'input'; }
    .container_86es0b::after { content: 'members'; }
    .panels_pog62O::after { content: 'user'; }
    .topControls_rTsZa_ .subtitleContainer_z_gUBg::after { display: none; }
}
"#;
        let res = compile_stylesheets(&[css], Theme::Darker);
        let shell = res.layout.expect("layout").shell;
        assert_eq!(shell.rail_width, Some(68.));
        assert_eq!(shell.rail_padding_top, Some(12.));
        assert_eq!(shell.rail_padding_bottom, Some(12.));

        let nav = res.panel_labels.guilds.as_ref().expect("nav label");
        assert_eq!(nav.text, "nav");
        assert_eq!(nav.color, Some(0x9999_99ff));
        assert_eq!(nav.hover_color, Some(0xcc88_ffff));
        assert_eq!(nav.background, Some(0x1414_14ff));
        assert_eq!(nav.font_size, 16.);
        assert_eq!(nav.font_weight, Some(500));
        assert_eq!(nav.top, -10.);
        assert_eq!(nav.left, Some(8.));
        assert_eq!(nav.padding_x, 4.);

        assert_eq!(
            res.panel_labels.chat_header.as_ref().map(|l| l.text.as_str()),
            Some("channel")
        );
        assert_eq!(
            res.panel_labels.composer.as_ref().map(|l| l.text.as_str()),
            Some("input")
        );
        assert_eq!(
            res.panel_labels.members.as_ref().map(|l| l.text.as_str()),
            Some("members")
        );
        assert_eq!(
            res.panel_labels.panels.as_ref().map(|l| l.text.as_str()),
            Some("user")
        );
    }

    #[test]
    fn friends_panel_labels_nested_surfaces_and_badge_aliases_are_extracted() {
        let css = r#"
:root {
    --bg-3: #1d1d1d;
    --bg-4: #141414;
    --text-0: #141414;
    --text-3: #b0b0b0;
    --text-4: #808080;
    --accent-2: #aa77ee;
    --label-color: #808080;
    --label-hover-color: #aa77ee;
    --label-font-weight: 500;
    --panel-labels: on;
    --badge-background-default: var(--accent-2);
    --badge-text-default: var(--text-0);
}
.sidebar_cR4ic2 {
    background-color: var(--bg-3);
}
.fixedContent_cR4ic2 {
    .wrapper_UcGqzv {
        background-color: var(--bg-4);
    }
}
.item_xyJHva {
    color: var(--text-4);
}
.item_xyJHva.active_xyJHva {
    color: var(--text-3);
}
.interactive_zln_tS {
    color: var(--text-4);
}
.interactive_zln_tS.interactiveSelected_zln_tS {
    color: var(--text-3);
}
@container body style(--panel-labels: on) {
    .container_zrUwGA > .container_ybUK7Z,
    .peopleColumn_zrUwGA,
    .nowPlayingColumn_zrUwGA,
    .container_FrbQJp > .container_ybUK7Z,
    .callContainer_hbKzX7 {
        &::after {
            display: block;
            color: var(--label-color);
            font-weight: var(--label-font-weight);
            top: -10px;
            left: 8px;
            background-color: var(--bg-4);
            padding: 0 4px;
            font-size: 16px;
        }
        &:hover::after {
            color: var(--label-hover-color);
        }
    }
    .container_zrUwGA > .container_ybUK7Z:after { content: 'friends'; }
    .peopleColumn_zrUwGA::after { content: 'friends list'; }
    .nowPlayingColumn_zrUwGA::after { content: 'activity'; }
    .container_FrbQJp > .container_ybUK7Z::after { content: 'thread'; }
    .callContainer_hbKzX7::after { content: 'vc'; }
}
"#;
        let res = compile_stylesheets(&[css], Theme::Darker);
        assert_eq!(res.tokens.get("--badge-primary-background"), Some(&0xaa77_eeff));
        assert_eq!(res.tokens.get("--badge-primary-text"), Some(&0x1414_14ff));
        assert_eq!(res.surfaces.settings_sidebar_bg, Some(0x1d1d_1dff));
        assert_eq!(res.surfaces.settings_search_bg, Some(0x1414_14ff));
        assert_eq!(res.surfaces.settings_item_color, Some(0x8080_80ff));
        assert_eq!(res.surfaces.settings_item_active_color, Some(0xb0b0_b0ff));
        assert_eq!(res.surfaces.dm_item_color, Some(0x8080_80ff));
        assert_eq!(res.surfaces.dm_item_selected_color, Some(0xb0b0_b0ff));

        let friends_header = res.panel_labels.friends_header.as_ref().expect("friends header label");
        assert_eq!(friends_header.text, "friends");
        assert_eq!(friends_header.color, Some(0x8080_80ff));
        assert_eq!(friends_header.hover_color, Some(0xaa77_eeff));
        assert_eq!(
            res.panel_labels.friends_list.as_ref().map(|l| l.text.as_str()),
            Some("friends list")
        );
        assert_eq!(
            res.panel_labels.friends_activity.as_ref().map(|l| l.text.as_str()),
            Some("activity")
        );
        for (label, text) in [(&res.panel_labels.call, "vc"), (&res.panel_labels.side_chat_header, "thread")] {
            let label = label.as_ref().expect(text);
            assert_eq!((label.text.as_str(), label.color), (text, Some(0x8080_80ff)));
        }
    }

    /// Runs `test` on a thread with a 1 MiB stack, so recursing once per nesting level overflows it.
    fn on_small_stack(test: impl FnOnce() + Send + 'static) {
        std::thread::Builder::new()
            .stack_size(1 << 20)
            .spawn(test)
            .unwrap()
            .join()
            .unwrap();
    }

    /// Each `:is()` / `:where()` list multiplies the branches. Past 64 the selector stays as written and matches
    /// nothing, so 25 two-way lists in 300 bytes no longer ask for 2^25 selectors.
    #[test]
    fn selector_lists_expand_to_at_most_sixty_four_branches() {
        assert_eq!(
            super::expand_selector_lists(":is(.a, .b) :where(.c, .d)"),
            [":is(.a) :where(.c)", ":is(.a) :where(.d)", ":is(.b) :where(.c)", ":is(.b) :where(.d)"]
        );
        let six = ":is(.a,.b) ".repeat(6);
        assert_eq!(super::expand_selector_lists(six.trim()).len(), 64);
        let seven = ":is(.a,.b) ".repeat(7);
        assert_eq!(super::expand_selector_lists(seven.trim()), [seven.trim()], "128 branches stay unexpanded");
        let many = format!("{}:root", ":is(.a,.b) ".repeat(25));
        assert_eq!(super::expand_selector_lists(&many), [many.as_str()]);
        let ten = format!("{}:root", ":is(a,b,c,d,e,f,g,h,i,j) ".repeat(6));
        assert_eq!(super::expand_selector_lists(&ten), [ten.as_str()]);
        let started = std::time::Instant::now();
        let css = format!("{many} {{ --many: red; }}\n{ten} {{ --ten: red; }}\n:is(:root, .x) {{ --kept: blue; }}");
        let resolved = compile_stylesheets(&[&css], Theme::Darker);
        assert!(started.elapsed() < std::time::Duration::from_secs(2), "{:?}", started.elapsed());
        assert_eq!(resolved.vars.get("--kept").map(String::as_str), Some("blue"));
        assert!(!resolved.vars.contains_key("--many") && !resolved.vars.contains_key("--ten"));
    }

    /// What a `:where()` holds weighs nothing, a `:where()` inside it included.
    #[test]
    fn nested_where_weighs_nothing() {
        let weight = |sel: &str| super::match_single_selector(sel, Theme::Darker).map(|m| m.specificity);
        assert_eq!(weight(".theme-dark :where(:root)"), Some(20));
        assert_eq!(weight(":where(.theme-dark :where(:root))"), Some(0));
        assert_eq!(weight(":where(.theme-dark) :is(:root)"), Some(10));
    }

    /// Thousands of nested `:where(` around `:root` are read in one pass each, not once per level.
    #[test]
    fn thousands_of_nested_where_match_without_recursing() {
        on_small_stack(|| {
            let n = 5_000;
            let deep = format!("{}:root{}", ":where(".repeat(n), ")".repeat(n));
            let started = std::time::Instant::now();
            let found = super::match_single_selector(&deep, Theme::Darker).map(|m| m.specificity);
            assert_eq!(found, Some(0));
            assert!(started.elapsed() < std::time::Duration::from_secs(2), "{:?}", started.elapsed());
        });
    }

    /// A selector or value nested thousands of levels deep is skipped without recursing through it.
    #[test]
    fn deeply_nested_preludes_and_values_compile_without_recursing() {
        on_small_stack(|| {
            let n = 50_000;
            let started = std::time::Instant::now();
            let css = format!(
                "{}:root{} {{ --deep: red; }}\n:root {{ --after: blue; --fn: {}1{}; --last: green; }}",
                ":where(".repeat(n),
                ")".repeat(n),
                "f(".repeat(n),
                ")".repeat(n)
            );
            let resolved = compile_stylesheets(&[&css], Theme::Darker);
            assert_eq!(resolved.vars.get("--after").map(String::as_str), Some("blue"));
            assert_eq!(resolved.vars.get("--last").map(String::as_str), Some("green"));
            assert!(started.elapsed() < std::time::Duration::from_secs(5), "{:?}", started.elapsed());
        });
    }

    /// Rules nested past the limit are skipped whole; the rules after them still apply.
    #[test]
    fn deeply_nested_rules_compile_without_recursing() {
        let ten = format!("{}:root {{ --ten: red; }}{}", "@media screen {".repeat(10), "}".repeat(10));
        let resolved = compile_stylesheets(&[&ten], Theme::Darker);
        assert_eq!(resolved.vars.get("--ten").map(String::as_str), Some("red"));
        on_small_stack(|| {
            let n = 50_000;
            for open in ["@media screen {", "@supports (color: red) {", ".x {", "@layer a { .x {"] {
                let blocks = n * open.matches('{').count();
                let css = format!(
                    "{}:root {{ --lost: red; }}{}\n:root {{ --kept: blue; }}",
                    open.repeat(n),
                    "}".repeat(blocks)
                );
                let resolved = compile_stylesheets(&[&css], Theme::Darker);
                assert_eq!(resolved.vars.get("--kept").map(String::as_str), Some("blue"), "{open}");
                assert!(!resolved.vars.contains_key("--lost"), "{open}");
            }
        });
    }

    /// A `var()` chain or nested fallbacks tens of thousands long end without recursing through every link; short
    /// chains resolve as before.
    #[test]
    fn long_var_chains_resolve_without_recursing() {
        on_small_stack(|| {
            let n = 20_000;
            let mut css = String::from(":root {");
            for i in 0..n {
                css.push_str(&format!(" --c{i}: var(--c{});", i + 1));
            }
            css.push_str(&format!(" --c{n}: #ff0000; --near: var(--n1); --n1: var(--n2); --n2: #123456; }}"));
            let started = std::time::Instant::now();
            let resolved = compile_stylesheets(&[&css], Theme::Darker);
            assert_eq!(resolved.tokens.get("--near"), Some(&0x1234_56ff));
            let expand = |expr: &str| {
                expand_var_expr(expr, &HashMap::new(), &mut HashMap::new(), &mut HashSet::new(), Theme::Darker)
            };
            assert_eq!(expand(&format!("{}#00ff00{}", "var(--missing, ".repeat(3), ")".repeat(3))), "#00ff00");
            let fallbacks = format!("{}#00ff00{}", "var(--missing, ".repeat(n), ")".repeat(n));
            assert_eq!(expand(&fallbacks), "");
            assert!(started.elapsed() < std::time::Duration::from_secs(5), "{:?}", started.elapsed());
        });
    }

    /// Variables that each name the next one twice stop at [`MAX_EXPANDED`] instead of doubling until memory runs out.
    #[test]
    fn doubling_variables_stop_at_the_length_limit() {
        let mut css = String::from(":root { --v0: 0123456789;");
        for i in 1..=40 {
            css.push_str(&format!(" --v{i}: var(--v{0}) var(--v{0});", i - 1));
        }
        css.push_str(" --kept: var(--near); --near: #123456; }");
        let resolved = compile_stylesheets(&[&css], Theme::Darker);
        assert!(resolved.vars.values().all(|value| value.len() <= super::MAX_EXPANDED + 1));
        assert_eq!(resolved.tokens.get("--kept"), Some(&0x1234_56ff));
        let raw = HashMap::from([
            ("--a".to_owned(), "x".repeat(super::MAX_EXPANDED / 2)),
            ("--b".to_owned(), "x".repeat(super::MAX_EXPANDED / 2 + 1)),
        ]);
        let length = |expr: &str| {
            expand_var_expr(expr, &raw, &mut HashMap::new(), &mut HashSet::new(), Theme::Darker).len()
        };
        assert_eq!(length("var(--a)var(--a)"), super::MAX_EXPANDED);
        assert_eq!(length("var(--b)var(--b)"), 0);
    }

    /// Absurd selectors saturate the specificity counters instead of overflowing them.
    #[test]
    fn specificity_saturates_on_absurd_selectors() {
        let ids = "#app-mount".repeat(700);
        let css = format!("{ids} body::before {{ background: red; }}");
        compile_stylesheets(&[&css], Theme::Darker);
        let classes = ":root".repeat(66_000);
        let found = super::timestamp_panels(&[classes.as_str(), ".timestamp_2i8Bfm"], Theme::Darker);
        assert!(found.is_some_and(|panels| panels.len() == 3 && panels.iter().all(|(_, s)| *s == u16::MAX)));
    }

    #[test]
    fn platform_classes_match_only_the_current_platform() {
        let css = r#"
            :root { --plat-val: 10px; --not-osx: 0px; }
            :root.platform-win { --plat-val: 20px; }
            :root.platform-osx { --plat-val: 30px; }
            :root.platform-linux { --plat-val: 40px; }
            html:not(.platform-osx) { --not-osx: 5px; }
        "#;
        let resolved = compile_stylesheets(&[css], Theme::Darker);
        let expected = if cfg!(target_os = "windows") {
            "20px"
        } else if cfg!(target_os = "macos") {
            "30px"
        } else if cfg!(target_os = "linux") {
            "40px"
        } else {
            "10px"
        };
        assert_eq!(resolved.vars.get("--plat-val").map(String::as_str), Some(expected));
        assert_eq!(
            resolved.vars.get("--not-osx").map(String::as_str),
            Some(if cfg!(target_os = "macos") { "0px" } else { "5px" })
        );
    }

    #[test]
    fn attribute_selectors_extract_chat_card_user_dock_composer_pill_and_rail_divider() {
        let css = r#"
            :root {
                --ink: 255 255 255;
                --base: 31 31 31;
                --card: 43 43 43;
                --bubble: 65 65 65;
                --border: rgba(255, 255, 255, 0.07);
                --safe-zone: 12px;
                --divider-toggle: on;
                --custom-app-top-bar-height: calc(calc(40px * 1.25) + 24px);
            }
            .theme-light {
                --ink: 22 22 30;
                --base: 242 243 245;
                --card: 255 255 255;
                --bubble: 238 238 242;
                --border: rgba(20, 20, 28, 0.10);
            }
            .theme-dark, .theme-darker {
                --app-frame-border: transparent !important;
            }
            #app-mount nav:is([class^="guilds_"], [class*=" guilds_"]) {
                position: fixed !important;
                transform: rotate(-90deg);
                background: transparent !important;
            }
            [data-list-id="guildsnav"] > [class*="scroller_"] > [class*="tutorialContainer_"]:has([data-list-item-id="guildsnav___home"])::after {
                content: "";
                background: rgb(var(--ink) / 0.2);
            }
            @container style(--divider-toggle: off) {
                [data-list-id="guildsnav"] > [class*="scroller_"] > [class*="tutorialContainer_"]:has([data-list-item-id="guildsnav___home"])::after {
                    display: none !important;
                }
            }
            .theme-light :is([class^="base_"], [class*=" base_"]) > :is([class^="content_"], [class*=" content_"]) > :is([class^="sidebar_"], [class*=" sidebar_"]) > :is([class^="sidebarList_"], [class*=" sidebarList_"]) {
                background: rgb(var(--base)) !important;
                border-top: 0 !important;
            }
            :is([class^="chat_"], [class*=" chat_"]),
            :is([class^="chat_"], [class*=" chat_"]) .container_86es0b {
                background: rgb(var(--base)) !important;
            }
            :is([class^="chat_"], [class*=" chat_"]) > :is([class^="subtitleContainer_"], [class*=" subtitleContainer_"]) > section,
            :is([class^="chat_"], [class*=" chat_"]) .container_86es0b {
                border: 0 !important;
            }
            :is([class^="chat_"], [class*=" chat_"]) main[class*="chatContent_"] {
                background: transparent !important;
                --card-gap: 8px;
                --card-side: 0px;
                --card-rb: 12px;
            }
            :is([class^="chat_"], [class*=" chat_"]) main[class*="chatContent_"]::before {
                content: "";
                left: var(--card-side) !important;
                right: var(--card-side) !important;
                bottom: var(--card-gap) !important;
                border-radius: 12px 12px var(--card-rb) var(--card-rb) !important;
                background: rgb(var(--card));
                box-shadow: 0 6px 24px rgba(0, 0, 0, 0.3);
            }
            :is([class^="sidebar_"], [class*=" sidebar_"]) > :is([class^="panels_"], [class*=" panels_"]) {
                background: transparent !important;
                border: 0 !important;
                border-radius: 0 !important;
                bottom: var(--safe-zone) !important;
            }
            :is([class^="panels_"], [class*=" panels_"]) [class*="buttons_"]:has(> .audioButtonParent_gKpIZP) {
                height: 44px;
                border-radius: 22px;
                background: rgb(18 18 18 / 0.35) !important;
                border: 1px solid var(--border);
                box-shadow: 0 6px 20px rgba(0, 0, 0, 0.35);
            }
            :is([class^="accountPopoutButtonWrapper_"], [class*=" accountPopoutButtonWrapper_"]) {
                position: fixed !important;
                top: 12px !important;
                height: 38px !important;
                border-radius: 19px !important;
                background: rgb(var(--ink) / 0.05) !important;
                border: 1px solid var(--border);
            }
            :is([class^="accountPopoutButtonWrapper_"], [class*=" accountPopoutButtonWrapper_"]) [class*="panelSubtextContainer_"] {
                display: none !important;
            }
            main[class*="chatContent_"] > form [class*="channelTextArea_"]::before {
                content: "";
                border-radius: 22px;
                background-color: rgb(var(--bubble) / max(0.94, var(--fl-live, 0)));
                box-shadow: inset 0 0 0 1px var(--border);
            }
            main[class*="chatContent_"] > form [class*="channelTextArea_"] > :is([class*="scrollableContainer_"], [class*="stackedBars_"]) {
                background-color: transparent !important;
            }
            /* Unrelated container must not leak into main composer */
            .user-profile-popout [class*="footer_"] [class*="channelTextArea_"] {
                border-radius: 2px !important;
                background: #ff0000 !important;
            }
            [class*="search_"] > [class*="searchBar_"] {
                border-radius: 999px !important;
            }
            :is([class^="chat_"], [class*=" chat_"]) > [class*="subtitleContainer_"] [class*="toolbar_"] > [class*="iconWrapper_"]:not(:hover) {
                color: rgb(var(--ink) / .88) !important;
            }
            form [class*="channelTextArea_"] :is([class*="buttons_"], [class*="attachWrapper_"]) :is(button, [role="button"]) {
                color: rgb(var(--ink) / .88) !important;
            }
            :is([class^="base_"], [class*=" base_"]) > :is([class^="bar_"], [class*=" bar_"]) {
                background: rgb(var(--base)) !important;
            }
            main[class*="chatContent_"] > form [class*="channelTextArea_"]:not(:has(> .stackedBars_2x8-Qn, .channelAttachmentArea_iH8bsl)) [class*="attachWrapper_"]::before,
            main[class*="chatContent_"] > form [class*="channelTextArea_"]:not(:has(> .stackedBars_2x8-Qn, .channelAttachmentArea_iH8bsl))::after {
                content: "";
                background-color: rgb(var(--bubble) / 0.94);
                box-shadow: inset 0 0 0 1px var(--border);
            }
            main[class*="chatContent_"] > form [class*="channelTextArea_"]:not(:has(.buttons_2x8-Qn > *))::after { content: none !important; }
            @container style(--gift: off) { form [class*="channelTextArea_"] [class*="buttons_"] > .container_ejC3ZL { display: none !important; } }
            @container style(--apps: off) { form [class*="channelTextArea_"] [class*="buttons_"] > .app-launcher-entrypoint { display: none !important; } }
            :is([class^="containerDefault_"], [class*=" containerDefault_"]) [class*="mainContent_"] h3[class*="name_"] {
                font-size: 11px !important;
                font-weight: 600 !important;
                text-transform: uppercase;
            }
            :is([class^="membersWrap_"], [class*=" membersWrap_"]) h2[class*="membersGroup_"] {
                font-size: 11px !important;
                font-weight: 700 !important;
                text-transform: uppercase;
            }
            :is([class^="chat_"], [class*=" chat_"]):has(> .content_z_gUBg > .container_86es0b) > :is([class^="subtitleContainer_"], [class*=" subtitleContainer_"]) > section::after {
                content: "Members";
                font-size: 20px;
                font-weight: 600;
            }
            li[id^="chat-messages-"] > [role="article"]:is([class*="mentioned_"])::before { width: auto; background: rgb(var(--ink) / 0.045); }
            li[id^="chat-messages-"] > [role="article"]:is([class*="mentioned_"]):hover::before { background: rgb(var(--ink) / 0.07); }
            li[id^="chat-messages-"] > [role="article"]:is([class*="mentioned_"])::after { content: ""; width: 3px; background: #ececf1; }
            li[id^="chat-messages-"] :is(.mention, .channelMention).interactive {
                border-radius: 999px !important;
                --chip: rgb(236 236 241 / 0.2);
                background: var(--chip) !important;
                color: #f9f9fb !important;
            }
            li[id^="chat-messages-"] :is(.mention, .channelMention).interactive:is(:hover, [aria-expanded="true"]) { --chip: red; }
            li[id^="chat-messages-"] [class*="timestamp_"]:not(:is([class*="markup_"], [class*="messageContent_"]) *) { opacity: 0; }
            li[id^="chat-messages-"]:hover [class*="timestamp_"]:not(:is([class*="markup_"], [class*="messageContent_"]) *) { opacity: 1; }
        "#;

        let dark = compile_stylesheets(&[css], Theme::Darker);
        assert!(dark.layout.is_none());
        assert!(dark.horizontal_guilds);
        assert!(
            crate::layout::HorizontalServerList::resolve_with_rotated(
                &dark.vars,
                dark.diagnostics.import_urls.iter().map(String::as_str),
                dark.horizontal_guilds,
            )
            .is_some()
        );
        assert_eq!(dark.top_bar_height, None);
        assert_eq!(
            dark.chat_card,
            Some(crate::ChatCard {
                background: 0x2b2b_2bff,
                radii: [12., 12., 12., 12.],
                inset_left: 0.,
                inset_right: 0.,
                inset_bottom: 8.,
                has_shadow: true,
            })
        );
        let dock = dark.user_dock.expect("floating user dock");
        assert_eq!(dock.bottom, 12.);
        assert_eq!(dock.pill_bg, 0x1212_1259);
        assert_eq!(dock.pill_radius, 22.);
        assert_eq!(dock.pill_border_color, Some(0xffff_ff12));
        assert!(dock.account_in_top_bar);
        assert_eq!(dock.account_pill_bg, Some(0xffff_ff0d));
        assert_eq!(dock.account_pill_radius, 19.);
        assert!(dock.account_hide_status);
        assert_eq!(dark.surfaces.chat_bg, Some(0x1f1f_1fff));
        assert_eq!(dark.surfaces.members_bg, Some(0x1f1f_1fff));
        assert!(dark.surfaces.members_border_none);
        assert!(dark.surfaces.chat_header_border_none);
        assert_eq!(dark.surfaces.composer_bg, Some(0x4141_41f0));
        assert_eq!(dark.surfaces.composer_inner_bg, Some(0));
        assert_eq!(dark.surfaces.composer_radius, Some(22.));
        assert_eq!(dark.surfaces.composer_border_color, Some(0xffff_ff12));
        assert_eq!(dark.surfaces.search_bar_radius, Some(32.));
        assert_eq!(dark.surfaces.rail_divider_color, Some(0xffff_ff33));
        assert!(!dark.surfaces.rail_divider_hidden);
        assert_eq!(dark.icons.header_bar_box, Some(0xffff_ffe0));
        assert_eq!(dark.icons.composer_button_box, Some(0xffff_ffe0));
        assert_eq!(dark.surfaces.title_bar_bg, Some(0x1f1f_1fff));
        assert_eq!(
            dark.surfaces.composer_bubbles,
            Some(crate::ComposerBubbles {
                background: 0x4141_41f0,
                border_color: Some(0xffff_ff12),
            })
        );
        assert_eq!(
            dark.surfaces.category_label,
            crate::LabelStyle { uppercase: true, size: Some(11.), weight: Some(600) }
        );
        assert_eq!(dark.surfaces.member_group_label.weight, Some(700));
        assert_eq!(dark.members_title.as_deref(), Some("Members"));
        assert_eq!(dark.tokens["--mention-background"], 0xecec_f133);
        assert_eq!(dark.tokens["--mention-foreground"], 0xf9f9_fbff);
        assert_eq!(dark.surfaces.mention_radius, Some(11.));
        assert!(dark.surfaces.timestamps_on_hover);
        assert_eq!(dark.surfaces.timestamp_color, None);
        assert_eq!(dark.surfaces.members_title.weight, Some(600));
        assert_eq!(
            dark.surfaces.mention,
            Some(crate::MentionLook {
                background: 0xffff_ff0b,
                hover: 0xffff_ff12,
                mark: Some(0xecec_f1ff),
                mark_width: 3.,
            })
        );
        assert!(!dark.surfaces.composer_gift_hidden && !dark.surfaces.composer_apps_hidden);
        let bare = compile_stylesheets(&[css, ":root { --gift: off; --apps: off; }"], Theme::Darker);
        assert!(bare.surfaces.composer_gift_hidden && bare.surfaces.composer_apps_hidden);

        // Every fill above is `!important` or on a pseudo-element, so a colour theme leaves them in place.
        assert_eq!(dark.colour_theme.surfaces, dark.surfaces);
        assert_eq!(dark.colour_theme.icons, dark.icons);

        // Toggling the divider off hides it cleanly.
        let hidden_div = compile_stylesheets(&[css, ":root { --divider-toggle: off; }"], Theme::Darker);
        assert!(hidden_div.surfaces.rail_divider_hidden);
        assert_eq!(hidden_div.surfaces.rail_divider_color, None);

        // Light mode picks up the light base and white chat card.
        let light = compile_stylesheets(&[css], Theme::Light);
        assert_eq!(light.chat_card.map(|c| c.background), Some(0xffff_ffff));
        assert_eq!(light.surfaces.chat_bg, Some(0xf2f3_f5ff));
        assert_eq!(light.surfaces.members_bg, Some(0xf2f3_f5ff));
        assert_eq!(light.frame.sidebar_list.background, Some(0xf2f3_f5ff));
        assert_eq!(light.surfaces.composer_bg, Some(0xeeee_f2f0));
        assert_eq!(light.surfaces.rail_divider_color, Some(0x1616_1e33));

        // A text border label on chatContent::before is not mistaken for a ChatCard.
        let label_css = r#"
            main[class*="chatContent_"]::before {
                content: "chat";
                background: #2b2b2b;
                border-radius: 12px;
            }
        "#;
        assert_eq!(compile_stylesheets(&[label_css], Theme::Darker).chat_card, None);
    }

    #[test]
    fn a_theme_hides_avatar_decorations_where_its_switch_is_on() {
        let css = r#"
            @property --remove-pfp-decor { syntax: 'off | on'; inherits: false; initial-value: off; }
            @container body style(--remove-pfp-decor: on) {
                .avatarDecoration_2i8Bfm,
                .avatarDecoration_XpIUHy { display: none !important; }
            }
        "#;
        let hidden = |css: &[&str]| {
            let theme = compile_stylesheets(css, Theme::Darker);
            assert_eq!(
                theme.colour_theme.surfaces.avatar_decorations_hidden,
                theme.surfaces.avatar_decorations_hidden
            );
            (theme.surfaces.avatar_decorations_hidden, theme.surfaces.message_decorations_hidden)
        };
        assert_eq!(hidden(&[css]), (false, false));
        assert_eq!(hidden(&[css, "body { --remove-pfp-decor: on; }"]), (true, true));
        assert_eq!(hidden(&[".avatarDecoration_2i8Bfm { display: none; }"]), (false, true));
    }

    #[test]
    fn a_colour_theme_wins_over_fills_without_important() {
        let css = r#"
            .chat_z_gUBg { background: #101010; border-radius: 4px; }
            .container_86es0b { background: #202020 !important; }
            .sidebarList_pog62O { background: #303030; border-radius: 6px; }
            .guilds_pog62O { background: #404040 !important; }
        "#;
        let theme = compile_stylesheets(&[css], Theme::Darker);
        assert_eq!(theme.surfaces.chat_bg, Some(0x1010_10ff));
        assert_eq!(theme.colour_theme.surfaces.chat_bg, None);
        assert_eq!(theme.colour_theme.surfaces.members_bg, Some(0x2020_20ff));
        assert_eq!(theme.colour_theme.frame.sidebar_list.background, None);
        assert_eq!(theme.colour_theme.frame.sidebar_list.radius, Some(6.));
        assert_eq!(theme.colour_theme.frame.guilds.background, Some(0x4040_40ff));
    }
}
