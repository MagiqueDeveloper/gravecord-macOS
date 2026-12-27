//! The Server Hub's row and page in the whole window, with the fixture's server.

use super::fixture::{self, GENERAL, GUILD, HUB};
use super::{PREFIX, Root};
use crate::net::{Request, RequestQueue, request_channel};
use gpui::{TestAppContext, VisualContext as _, VisualTestContext, px, size};
use serde_json::{Value, json};
use std::collections::HashMap;

const ME: u64 = 1;
const ROW: &str = "server-hub-link";

fn run(
    test: impl FnOnce(&gpui::Entity<Root>, &mut RequestQueue, &mut VisualTestContext) + Send + 'static,
) {
    std::thread::Builder::new()
        .stack_size(128 << 20)
        .spawn(move || {
            let mut app = TestAppContext::single();
            let (requests, mut queue) = request_channel();
            let (updates, _) = tokio::sync::mpsc::unbounded_channel();
            let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));
            root.update(cx, |root, cx| {
                root.stores.dispatch(
                    "READY",
                    &json!({"user": {"id": ME.to_string(), "username": "me"}, "guilds": []}),
                );
                root.ready = true;
                cx.notify();
            });
            let window = cx.window_handle();
            cx.simulate_window_resize(window, size(px(1600.), px(1000.)));
            test(&root, &mut queue, cx);
            app.update(|cx| cx.quit());
            app.run_until_parked();
        })
        .unwrap()
        .join()
        .unwrap();
}

/// The probes of a new frame.
fn drawn(root: &gpui::Entity<Root>, cx: &mut VisualTestContext) -> HashMap<String, [f32; 4]> {
    cx.run_until_parked();
    crate::parity::clear();
    root.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    crate::parity::snapshot().into_iter().collect()
}

/// The hub's requests since the last call, as `METHOD route`, with their keys and bodies.
fn asked(queue: &mut RequestQueue) -> Vec<(String, String, Option<Value>)> {
    std::iter::from_fn(|| queue.try_recv())
        .filter_map(|request| match request {
            Request::Rest {
                key: Some(key),
                method,
                route,
                body,
            } if key.starts_with(PREFIX) => Some((key, format!("{method} {route}"), body)),
            _ => None,
        })
        .collect()
}

fn case(root: &gpui::Entity<Root>, cx: &mut VisualTestContext, name: &str) {
    root.update(cx, |root, cx| root.script_server_hub(name, cx));
}

fn server(root: &gpui::Entity<Root>, cx: &mut VisualTestContext, owner: u64, published: bool) {
    root.update(cx, |root, cx| {
        root.stores
            .experiments
            .set_override(dc_state::guild_space::GUILD_SPACE_EXPERIMENT, Some(1));
        root.stores
            .dispatch("GUILD_CREATE", &fixture::guild(owner, ME, published));
        root.select(GUILD, Some(GENERAL));
        cx.notify();
    });
}

#[test]
fn the_row_opens_the_page_and_a_channel_leaves_it() {
    run(|root, _, cx| {
        server(root, cx, 2, true);
        let row = drawn(root, cx)[ROW];
        cx.simulate_click(
            gpui::point(px(row[0] + row[2] / 2.), px(row[1] + row[3] / 2.)),
            gpui::Modifiers::none(),
        );
        cx.run_until_parked();
        root.update(cx, |root, _| {
            assert!(root.guild_space_open);
            assert_eq!((root.guild, root.channel), (Some(GUILD), None));
            assert!(root.server_hub.view.is_some());
        });
        root.update(cx, |root, _| root.select(GUILD, Some(GENERAL)));
        drawn(root, cx);
        root.update(cx, |root, cx| {
            assert!(!root.guild_space_open);
            assert_eq!(root.channel, Some(GENERAL));
            assert!(root.server_hub.view.is_none());
            root.go_back(cx);
            assert!(root.guild_space_open);
            root.go_forward(cx);
            assert!(!root.guild_space_open);
            assert_eq!(root.channel, Some(GENERAL));
        });
    });
}

#[test]
#[cfg(target_os = "macos")]
fn the_whiteboard_stays_inside_the_hub_and_leaves_with_it() {
    use super::whiteboard::WHITEBOARD;
    use crate::ui::live_activity::tokens_key;

    run(|root, _, cx| {
        case(root, cx, "admin");
        root.update(cx, |root, cx| {
            root.stores.session_id = Some("session".into());
            root.fetched.insert(
                tokens_key(WHITEBOARD),
                json!([{
                    "id": "1", "application": {"id": WHITEBOARD}, "scopes": ["identify"]
                }]),
            );
            cx.notify();
        });
        drawn(root, cx);
        let joined = json!({"guild_id": GUILD.to_string(), "instance": {
            "application_id": WHITEBOARD, "launch_id": "launch", "composite_instance_id": "instance",
            "location": {"id": "location", "kind": "gc", "channel_id": HUB.to_string(), "guild_id": GUILD.to_string()},
            "participants": [{"user_id": ME.to_string(), "session_id": "session"}]
        }});
        root.update(cx, |root, cx| {
            assert!(root.activities.is_launching());
            root.activity_fetched(
                &format!("activity:interaction:{WHITEBOARD}"),
                &json!({"ok": true}),
                cx,
            );
            assert!(root.guild_space_open);
            assert_eq!(root.channel, None);
            root.activity_instance_update(&joined, cx);
        });
        drawn(root, cx);
        let clip = root.update(cx, |root, _| {
            assert!(!root.activities.pip);
            root.server_hub_clip().expect("the hub owns the stage")
        });
        assert!(clip.size.height > px(0.));
        case(root, cx, "bottom");
        drawn(root, cx);
        root.update(cx, |root, _| {
            assert_eq!(root.server_hub_clip(), Some(clip));
            assert!(!root.activities.pip);
            root.select(GUILD, Some(GENERAL));
        });
        drawn(root, cx);
        root.update(cx, |root, cx| {
            assert!(root.activities.running.is_none());
            assert!(root.server_hub_clip().is_none());
            root.activity_instance_update(&joined, cx);
            assert!(root.activities.running.is_none());
            assert_eq!(root.channel, Some(GENERAL));
        });
    });
}

#[test]
fn a_draft_shows_its_row_to_managers_only() {
    run(|root, _, cx| {
        server(root, cx, 2, false);
        assert!(!drawn(root, cx).contains_key(ROW));
        root.update(cx, |root, cx| {
            root.open_server_hub(GUILD, cx);
            assert!(!root.guild_space_open);
        });
        server(root, cx, ME, false);
        assert!(drawn(root, cx).contains_key(ROW));
        root.update(cx, |root, cx| {
            root.open_server_hub(GUILD, cx);
            assert!(root.guild_space_open);
        });
        // The hub is turned off elsewhere: its page gives way to a channel.
        root.update(cx, |root, cx| {
            root.stores.dispatch(
                "GUILD_UPDATE",
                &json!({"id": GUILD.to_string(), "guild_space_settings": {"enabled": false, "publish_status": 0}}),
            );
            cx.notify();
        });
        assert!(!drawn(root, cx).contains_key(ROW));
        root.update(cx, |root, _| {
            assert!(!root.guild_space_open);
            assert_eq!(root.channel, Some(GENERAL));
        });
    });
}

#[test]
fn the_hubs_own_channel_is_in_no_list() {
    run(|root, _, cx| {
        server(root, cx, ME, true);
        root.update(cx, |root, _| {
            let guild = root.stores.guild(GUILD).unwrap();
            assert_eq!(
                guild.guild_space_channel.as_ref().map(|hub| hub.id),
                Some(HUB)
            );
            assert!(guild.channels.iter().all(|channel| channel.id != HUB));
        });
    });
}

#[test]
fn every_widget_is_drawn_and_an_unknown_one_is_not_there() {
    const CARDS: [&str; 5] = [
        "server-hub-image-text",
        "server-hub-leaderboard",
        "server-hub-popular-games",
        "server-hub-popular-music",
        "server-hub-whiteboard-card",
    ];
    run(|root, queue, cx| {
        case(root, cx, "all");
        let probes = drawn(root, cx);
        for card in CARDS {
            let bounds = probes.get(card).unwrap_or_else(|| panic!("no {card}"));
            assert!(bounds[2] > 200. && bounds[3] > 80., "{card}: {bounds:?}");
        }
        root.update(cx, |root, _| {
            let space = root.server_hub.space(GUILD).unwrap();
            assert_eq!(space.widgets.len(), 6);
        });
        // The music card is in the wide column, the ranking in the other.
        assert!(probes[CARDS[3]][0] < probes[CARDS[1]][0]);
        // Members do not see what is locked.
        case(root, cx, "locked");
        assert!(drawn(root, cx).contains_key(CARDS[4]));
        for name in [
            "empty",
            "no-data",
            "loading",
            "widgets-loading",
            "failed",
            "widgets-failed",
            "missing",
            "artists",
            "listeners",
            "upsell",
            "leaderboard",
            "podium",
            "podium-leaderboard",
            "sharing",
            "music-sharing",
            "unpublished-admin",
        ] {
            case(root, cx, name);
            let cards = drawn(root, cx)
                .keys()
                .filter(|key| CARDS.contains(&key.as_str()))
                .count();
            let none = matches!(name, "empty" | "loading" | "failed" | "missing");
            assert_eq!(cards, if none { 0 } else { 5 }, "{name}");
        }
        assert_eq!(asked(queue), Vec::new());
    });
}

#[test]
fn a_chosen_song_has_its_player_and_the_number_of_a_game_its_list() {
    run(|root, queue, cx| {
        case(root, cx, "all");
        let before = drawn(root, cx)["server-hub-popular-music"][3];
        let pages = |queue: &mut RequestQueue| -> Vec<String> {
            std::iter::from_fn(|| queue.try_recv())
                .filter_map(|request| match request {
                    Request::SpotifyEmbed { page, .. } => Some(page),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(pages(queue), Vec::<String>::new());
        root.update(cx, |root, _| {
            let view = root.server_hub.view.as_mut().unwrap();
            view.music.get_mut("16").unwrap().selected = Some("track1".to_owned());
        });
        let after = drawn(root, cx)["server-hub-popular-music"][3];
        assert!(after > before + 40., "{before} {after}");
        assert_eq!(pages(queue), ["track/track1"]);

        case(root, cx, "players");
        let list = drawn(root, cx)["server-hub-players"];
        // Five rows and the line for the others, inside the padding and the border.
        assert_eq!(list[3], 6. * 36. + 18.);
        root.update(cx, |root, cx| {
            assert!(root.server_hub_players_layer(cx).is_some());
            assert!(root.close_server_hub_players());
            assert!(root.server_hub_players_layer(cx).is_none());
        });
    });
}

#[test]
fn the_page_asks_for_the_space_and_then_for_its_widgets() {
    run(|root, queue, cx| {
        server(root, cx, 2, true);
        root.update(cx, |root, cx| root.open_server_hub(GUILD, cx));
        drawn(root, cx);
        let first = asked(queue);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].1, format!("GET /guilds/{GUILD}/space"));
        let answer = json!({"ok": true, "status": 200, "body": fixture::space(false)});
        root.update(cx, |root, cx| {
            root.server_hub_answered(&first[0].0, &answer, cx)
        });
        drawn(root, cx);
        let second = asked(queue);
        assert_eq!(second.len(), 1);
        assert_eq!(
            second[0].1,
            format!(
                "GET /guilds/{GUILD}/space/widgets/hydrate?widget_ids=15&widget_ids=16&widget_ids=14"
            )
        );
        let answer =
            json!({"ok": true, "status": 200, "body": fixture::widgets(ME, chrono::Utc::now(), 3)});
        root.update(cx, |root, cx| {
            root.server_hub_answered(&second[0].0, &answer, cx)
        });
        drawn(root, cx);
        root.update(cx, |root, _| {
            for id in ["14", "15", "16"] {
                assert_eq!(
                    root.server_hub.hydration(GUILD, id).status,
                    super::Status::Success
                );
            }
        });
        assert_eq!(asked(queue), Vec::new());
    });
}

#[test]
fn publishing_and_disabling_send_the_official_bodies() {
    run(|root, queue, cx| {
        server(root, cx, ME, false);
        root.update(cx, |root, cx| {
            root.publish_server_hub(GUILD, cx);
            root.publish_server_hub(GUILD, cx);
        });
        let sent = asked(queue);
        assert_eq!(sent.len(), 1, "a second press waits for the first");
        assert_eq!(sent[0].1, format!("PATCH /guilds/{GUILD}/space/settings"));
        assert_eq!(sent[0].2, Some(json!({"publish_status": 1})));
        let answer =
            json!({"ok": true, "status": 200, "body": {"enabled": true, "publish_status": 1}});
        root.update(cx, |root, cx| {
            root.server_hub_answered(&sent[0].0, &answer, cx);
            assert!(root.server_hub_published(GUILD));
            root.disable_server_hub(GUILD);
        });
        assert_eq!(
            asked(queue)[0].2,
            Some(json!({"enabled": false, "publish_status": 0}))
        );
    });
}
