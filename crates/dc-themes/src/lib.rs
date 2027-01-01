//! Pure-Rust BetterDiscord / Vencord `.theme.css` and QuickCSS engine for gravecord.
//!
//! Compiles standard `.theme.css` files, `@import` chains, modern CSS Color 4/5 (`oklch`, `oklab`,
//! `color-mix`, `hsl`, `rgb`, `var()`, `calc()`, `@container style(...)`), `@font-face` declarations,
//! background wallpapers/gradients, and the floating-panel geometry of the main window (`layout`) into gravecord's
//! native GPUI theme token table.

pub mod aliases;
pub mod color;
pub mod emoji;
pub mod layout;
pub mod loader;
pub mod meta;
mod old_names;
pub mod parser;
pub mod settings;

/// How deep a theme's blocks, `var()` links and colour functions may nest before the rest is skipped. Real themes
/// stay under ten levels; each one costs a stack frame on the thread that compiles or scans the theme.
pub(crate) const MAX_NESTING: usize = 64;

/// The longest value `var()`s may build, in bytes. Room for the pictures themes carry as data, and an end for variables
/// that double each other.
pub(crate) const MAX_EXPANDED: usize = 8 << 20;

pub use emoji::EmojiRules;
pub use layout::{
    ChatCard, ComposerBubbles, FrameBox, IconBox, IconTints, LabelBox, LabelStyle, MentionLook, MessageCard, PanelLabel, PanelLabelSlot,
    PanelLabels, RowFills, ThemeFrame, ThemeLayout, ThemeRadii, ThemeSurfaces, UserDock,
};
pub use loader::{LoaderArt, LoaderFont, LoaderShine, ThemeLoader};
pub use meta::{ThemeMeta, parse_meta};
pub use parser::{
    FontFaceSpec, GradientSpec, LetterSpacing, ResolvedTheme, ThemeBackground, ThemeDiagnostics, UnderColourTheme,
    compile_stylesheets, compile_themes, extract_css_url, extract_imports, parse_linear_gradient,
};
