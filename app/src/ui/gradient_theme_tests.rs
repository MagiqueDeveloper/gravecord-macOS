//! What the `.custom-theme-background` rules change in the chat and the voice panel, read off the boxes a whole
//! `Root` paints with and without a colour theme.
use super::settings::client_theme::{self, Custom};
use super::tooltip::{Body, Side, Tip};
use super::{Root, color, set_theme};
use crate::net::{Update, request_channel};
use dc_state::Id;
use dc_tokens::Theme;
use gpui::{Entity, Hsla, Modifiers, Rgba, TestAppContext, VisualTestContext, point, px, rgba, size};
use serde_json::json;

const GUILD: Id = 10;
const TEXT: Id = 11;
const VOICE: Id = 20;

/// Sunset and Mint Apple (module 873298).
const DARK_PRESET: u64 = 8;
const LIGHT_PRESET: u64 = 0;

fn run(test: impl FnOnce(&Entity<Root>, &mut VisualTestContext) + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(128 << 20)
        .spawn(move || {
            let mut app = TestAppContext::single();
            crate::ui::motion::force_reduced(Some(true));
            let (requests, _queue) = request_channel();
            let (updates, _) = tokio::sync::mpsc::unbounded_channel();
            let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));
            cx.simulate_resize(size(px(1280.), px(1100.)));
            root.update(cx, |root, cx| {
                root.stores.dispatch(
                    "READY",
                    &json!({
                        "user": {"id": "1", "username": "me"},
                        "session_id": "1",
                        "guilds": [{
                            "id": GUILD.to_string(),
                            "properties": {"name": "Guild", "owner_id": "1"},
                            "roles": [{"id": GUILD.to_string(), "name": "@everyone", "permissions": "68672"}],
                            "channels": [
                                {"id": TEXT.to_string(), "type": 0, "name": "general", "position": 0},
                                {"id": VOICE.to_string(), "type": 2, "name": "Voice", "position": 1},
                            ],
                        }],
                        "private_channels": [],
                    }),
                );
                root.ready = true;
                root.select(GUILD, Some(TEXT));
                root.update(Update::Messages { channel: TEXT, page: json!([message()]), started_ms: 0 }, cx);
                cx.notify();
            });
            cx.run_until_parked();
            test(&root, cx);
            client_theme::show_preset(None);
            set_theme(Theme::Darker);
        })
        .unwrap()
        .join()
        .unwrap();
}

/// One message with what the rules reach: code, a file, an embed with a hidden spoiler and three reactions.
fn message() -> serde_json::Value {
    let reaction = |name: &str, me: bool| {
        json!({"emoji": {"id": null, "name": name}, "count": 2, "me": me, "me_burst": false,
               "burst_count": 0, "count_details": {"normal": 2, "burst": 0}, "burst_colors": []})
    };
    json!({
        "id": "1400000000000000000", "channel_id": TEXT.to_string(), "type": 0,
        "content": "`inline`\n```\nblock\n```",
        "author": {"id": "2", "username": "other"},
        "timestamp": "2026-12-22T12:48:00Z",
        "attachments": [{
            "id": "77", "filename": "archive.bin", "size": 47_800, "content_type": "application/octet-stream",
            "url": "https://cdn.discordapp.com/attachments/11/77/archive.bin?ex=1&is=2&hm=3",
        }],
        "embeds": [{"type": "rich", "title": "Embed", "description": "a ||hidden|| word"}],
        "reactions": [reaction("👍", true), reaction("🎉", false)],
    })
}

/// Puts `preset` (or none) over `palette` and draws everything again.
fn preset(root: &Entity<Root>, preset: Option<u64>, palette: Theme, cx: &mut VisualTestContext) {
    client_theme::show_preset(preset);
    set_theme(palette);
    redraw(root, cx);
}

/// Draws everything again, and once more when what moves has arrived.
fn redraw(root: &Entity<Root>, cx: &mut VisualTestContext) {
    for _ in 0..2 {
        crate::ui::motion::freeze(Some(crate::ui::motion::now() + 5000.));
        root.update(cx, |_, cx| cx.notify());
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
}

struct Drawn {
    fill: Hsla,
    /// The colour of its border, which a box paints on its own over its fill.
    border: Option<Hsla>,
    at: (f32, f32),
    size: (f32, f32),
    radius: f32,
}

fn drawn(cx: &mut VisualTestContext) -> Vec<Drawn> {
    let (quads, scale) = cx.update(|window, _| (window.painted_quads(), window.scale_factor()));
    quads
        .into_iter()
        .filter_map(|quad| {
            Some(Drawn {
                fill: quad.background.as_solid()?,
                border: (quad.border_widths.top.as_f32() > 0.).then_some(quad.border_color),
                at: (quad.bounds.origin.x.as_f32() / scale, quad.bounds.origin.y.as_f32() / scale),
                size: (
                    quad.bounds.size.width.as_f32() / scale,
                    quad.bounds.size.height.as_f32() / scale,
                ),
                radius: quad.corner_radii.top_left.as_f32() / scale,
            })
        })
        .collect()
}

fn same(a: Hsla, b: Rgba) -> bool {
    let a: Rgba = a.into();
    [(a.r, b.r), (a.g, b.g), (a.b, b.b), (a.a, b.a)]
        .iter()
        .all(|(a, b)| (a - b).abs() < 0.004)
}

/// The boxes with this fill, or with any, and this border.
fn bordered(boxes: &[Drawn], fill: Option<Rgba>, border: Rgba) -> Vec<&Drawn> {
    boxes
        .iter()
        .filter(|quad| quad.fill.a > 0. && fill.is_none_or(|fill| same(quad.fill, fill)))
        .filter(|quad| {
            boxes.iter().any(|frame| {
                (frame.at, frame.size) == (quad.at, quad.size)
                    && frame.border.is_some_and(|own| same(own, border))
            })
        })
        .collect()
}

fn count(boxes: &[Drawn], fill: Rgba, border: Rgba) -> usize {
    bordered(boxes, Some(fill), border).len()
}

#[test]
fn a_colour_theme_gives_reactions_a_border_and_the_translucent_fill() {
    run(|root, cx| {
        for (theme, palette) in [(DARK_PRESET, Theme::Darker), (LIGHT_PRESET, Theme::Light)] {
            preset(root, Some(theme), palette, cx);
            let boxes: Vec<Drawn> = drawn(cx).into_iter().filter(|quad| quad.size.1 == 30.).collect();
            // The other's pill and the add button.
            assert_eq!(count(&boxes, color("--background-mod-subtle"), color("--border-strong")), 2, "{palette:?}");
            let brand = color("--brand-500");
            assert_eq!(count(&boxes, Rgba { a: 0.15, ..brand }, brand), 1, "{palette:?}");
            assert_eq!(client_theme::own_reaction_count(), color("--text-brand"));
        }
        preset(root, None, Theme::Darker, cx);
        let boxes = drawn(cx);
        assert_eq!(count(&boxes, color("--background-mod-subtle"), color("--border-strong")), 0);
        assert_eq!(
            count(
                &boxes,
                color("--reaction-background-reacted-default"),
                color("--reaction-border-reacted-default")
            ),
            1
        );
        assert_eq!(client_theme::own_reaction_count(), color("--reaction-text-reacted-default"));
    });
}

#[test]
fn a_colour_theme_gives_cards_and_code_their_own_fill() {
    run(|root, cx| {
        for (theme, palette) in [(DARK_PRESET, Theme::Darker), (LIGHT_PRESET, Theme::Light)] {
            preset(root, Some(theme), palette, cx);
            let boxes = drawn(cx);
            // The file and the embed.
            let cards = |boxes: &[Drawn], fill| {
                boxes
                    .iter()
                    .filter(|quad| quad.size.1 >= 60. && quad.size.0 > 100. && quad.size.0 < 530.)
                    .filter(|quad| same(quad.fill, fill))
                    .count()
            };
            assert_eq!(cards(&boxes, color("--background-mod-subtle")), 2, "{palette:?}");
            let code = client_theme::code_fill();
            assert_ne!(code, color("--background-code"));
            let of = |fill| boxes.iter().filter(|quad| same(quad.fill, fill)).count();
            assert_eq!((of(code), of(color("--background-code"))), (2, 0), "{palette:?}");
        }
        preset(root, None, Theme::Darker, cx);
        let of = |boxes: &[Drawn], fill| boxes.iter().filter(|quad| same(quad.fill, fill)).count();
        let boxes = drawn(cx);
        assert_eq!(of(&boxes, color("--background-code")), 2);
    });
}

/// `.theme-dark.custom-theme-background .embedFull_XyW1ZT` has a spoiler colour of its own.
#[test]
fn a_spoiler_in_an_embed_is_near_black_under_a_dark_colour_theme() {
    run(|root, cx| {
        let hidden = |fill: Rgba, cx: &mut VisualTestContext| {
            drawn(cx)
                .iter()
                .filter(|quad| same(quad.fill, fill) && quad.size.1 < 24. && quad.size.0 > 20. && quad.size.0 < 80.)
                .count()
        };
        preset(root, Some(DARK_PRESET), Theme::Darker, cx);
        assert_eq!(hidden(color("--primary-760"), cx), 1);
        preset(root, Some(LIGHT_PRESET), Theme::Light, cx);
        assert_eq!(hidden(color("--spoiler-hidden-background"), cx), 1);
        preset(root, None, Theme::Darker, cx);
        assert_eq!(hidden(color("--spoiler-hidden-background"), cx), 1);
    });
}

#[test]
fn a_colour_theme_shows_the_track_of_the_chat_scrollbar_without_the_pointer() {
    run(|root, cx| {
        cx.simulate_mouse_move(point(px(2.), px(2.)), None, Modifiers::none());
        let tracks = |cx: &mut VisualTestContext| {
            let height = f32::from(root.read_with(cx, |root, _| root.list.viewport_bounds().size.height));
            drawn(cx)
                .iter()
                .filter(|quad| quad.size.0 == 8. && (quad.size.1 - (height - 44.)).abs() < 1.)
                .filter(|quad| same(quad.fill, color("--background-mod-muted")))
                .count()
        };
        preset(root, Some(DARK_PRESET), Theme::Darker, cx);
        assert_eq!(tracks(cx), 1);
        preset(root, None, Theme::Darker, cx);
        assert_eq!(tracks(cx), 0);
    });
}

/// The camera, screen, activity and soundboard buttons: the gradient under the `low` layer, `high` under the pointer.
#[test]
fn the_wide_voice_buttons_repaint_the_gradient() {
    run(|root, cx| {
        root.update(cx, |root, _| root.fake_guild_call(GUILD, VOICE));
        preset(root, Some(DARK_PRESET), Theme::Darker, cx);
        let layers = |alpha: u32, cx: &mut VisualTestContext| {
            drawn(cx)
                .iter()
                .filter(|quad| same(quad.fill, rgba(alpha)) && quad.radius == 8. && quad.size.1 < 50.)
                .count()
        };
        assert_eq!((layers(0xcc, cx), layers(0xbf, cx)), (4, 0));
        let screen = root.read_with(cx, |root, _| root.tip_anchors.borrow()["voice-screen"]);
        cx.simulate_mouse_move(screen.center(), None, Modifiers::none());
        redraw(root, cx);
        assert_eq!((layers(0xcc, cx), layers(0xbf, cx)), (4, 1));
        preset(root, None, Theme::Darker, cx);
        assert_eq!((layers(0xcc, cx), layers(0xbf, cx)), (0, 0));
    });
}

/// `.custom-theme-background .tooltip_3_v8qp` against the newer `tooltip_ZDdyhE`.
#[test]
fn only_the_older_tooltip_takes_the_strong_border() {
    run(|root, cx| {
        let strong = |body: Body, cx: &mut VisualTestContext| {
            let anchor = gpui::Bounds::new(point(px(600.), px(500.)), size(px(20.), px(20.)));
            root.update(cx, |root, _| {
                root.tip = Some(super::tooltip::Active::new("probe".into(), Tip::body(body, Side::Top), anchor));
            });
            redraw(root, cx);
            bordered(&drawn(cx), None, color("--border-strong"))
                .iter()
                .filter(|quad| quad.radius == 8. && quad.fill.a == 1. && (30. ..40.).contains(&quad.size.1))
                .count()
        };
        preset(root, Some(DARK_PRESET), Theme::Darker, cx);
        assert_eq!(strong(Body::Legacy("Copy".into()), cx), 1);
        assert_eq!(strong(Body::Green("Copied".into()), cx), 1);
        assert_eq!(strong(Body::Text("Mute".into()), cx), 0);
        preset(root, None, Theme::Darker, cx);
        assert_eq!(strong(Body::Legacy("Copy".into()), cx), 0);
        assert_eq!(strong(Body::Green("Copied".into()), cx), 0);
    });
}

/// `.custom-client-theme` goes with the user's own colours: a preset leaves muted channels and the hint of the message
/// box alone, and so does a light palette.
#[test]
fn only_dark_colours_of_ones_own_fade_muted_channels_and_the_hint() {
    run(|root, cx| {
        let own = |light: bool| Custom {
            colors: vec![0x58_65f2],
            angle: 0.,
            base_mix: 74.,
            light,
        };
        let hint = |cx: &mut VisualTestContext| {
            root.read_with(cx, |root, cx| root.composer.read(cx).placeholder_color())
        };
        let faint = |name: &str| {
            let own = color(name);
            Rgba { a: own.a * 0.4, ..own }
        };
        client_theme::show_custom(&own(false));
        assert_eq!(client_theme::muted_channel_color(), Some(faint("--text-muted")));
        assert!(same(hint(cx), faint("--text-default")));
        client_theme::show_custom(&own(true));
        assert_eq!(client_theme::muted_channel_color(), None);
        assert!(same(hint(cx), color("--channel-text-area-placeholder")));
        for theme in [Some(DARK_PRESET), None] {
            preset(root, theme, Theme::Darker, cx);
            assert_eq!(client_theme::muted_channel_color(), None);
            assert!(same(hint(cx), color("--channel-text-area-placeholder")));
        }
    });
}
