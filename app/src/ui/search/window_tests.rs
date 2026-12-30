//! The box, its list, its requests and its results together.
use super::*;
use crate::net::{RequestQueue, Update, request_channel};
use dc_state::Stores;
use gpui::{AppContext, Entity, Keystroke, Modifiers, TestAppContext, VisualTestContext};
use serde_json::{Value, json};
use std::time::Duration;

const GUILD: Id = 81_384_788_765_712_384;
const OTHER_GUILD: Id = 81_384_788_765_712_385;
const DM: Id = 60;

/// Two servers and a direct message, the first server open.
fn stores(stores: &mut Stores) {
    let guild = |id: Id, channels: Value| {
        json!({"id": id.to_string(), "properties": {"name": "Example", "owner_id": "2"},
            "roles": [{"id": id.to_string(), "name": "@everyone", "permissions": "68608"}],
            "channels": channels})
    };
    let channels = json!([
        {"id": "50", "name": "Text", "type": 4},
        {"id": "51", "name": "general", "type": 0, "parent_id": "50"},
        {"id": "52", "name": "endings", "type": 0, "flags": super::super::channel_settings::IS_SPOILER_CHANNEL}
    ]);
    let elsewhere = json!([{"id": "71", "name": "general", "type": 0}]);
    stores.dispatch(
        "READY",
        &json!({
            "user": {"id": "1", "username": "me"},
            "user_settings_proto": "",
            "users": [{"id": "9", "username": "friend", "global_name": "A Friend"}],
            "private_channels": [{"id": DM.to_string(), "type": 1, "recipient_ids": ["9"]}],
            "guilds": [guild(GUILD, channels), guild(OTHER_GUILD, elsewhere)]
        }),
    );
    stores.dispatch(
        "GUILD_MEMBERS_CHUNK",
        &json!({"guild_id": GUILD.to_string(), "members": [
            {"user": {"id": "7", "username": "somebody", "global_name": "Shown Name"},
             "nick": "Known Here", "roles": []}
        ]}),
    );
}

fn root(cx: &mut TestAppContext) -> (Entity<Root>, RequestQueue, &mut VisualTestContext) {
    let (requests, queue) = request_channel();
    let (updates, _) = tokio::sync::mpsc::unbounded_channel();
    let cx = cx.add_empty_window();
    let root = cx.update(|_, cx| cx.new(|cx| Root::new(requests, updates, cx)));
    root.update_in(cx, |root, window, cx| {
        stores(&mut root.stores);
        root.guild = Some(GUILD);
        root.channel = Some(51);
        root.focus_search(window, cx);
    });
    (root, queue, cx)
}

/// What a frame does for the box.
fn draw(root: &Entity<Root>, cx: &mut VisualTestContext) {
    root.update_in(cx, |root, window, cx| {
        root.search_field(window, cx);
    });
}

fn write(root: &Entity<Root>, text: &str, cx: &mut VisualTestContext) {
    let field = root.read_with(cx, |root, _| root.search.as_ref().unwrap().field.clone());
    field.update(cx, |field, cx| field.insert(text, cx));
    draw(root, cx);
}

/// Enter: the chosen row of the list, else the text.
fn enter(root: &Entity<Root>, cx: &mut VisualTestContext) {
    let key = Keystroke::parse("enter").unwrap();
    let taken = root.update_in(cx, |root, window, cx| root.search_popout_key(&key, window, cx));
    if !taken {
        let field = root.read_with(cx, |root, _| root.search.as_ref().unwrap().field.clone());
        field.update(cx, |field, cx| field.submit(cx));
    }
    cx.run_until_parked();
}

fn text(root: &Entity<Root>, cx: &mut VisualTestContext) -> String {
    root.read_with(cx, |root, cx| root.search.as_ref().unwrap().field.read(cx).text().to_owned())
}

fn open_list(root: &Entity<Root>, cx: &mut VisualTestContext) -> bool {
    root.read_with(cx, |root, _| root.search.as_ref().unwrap().focused)
}

fn answer(root: &Entity<Root>, key: String, body: Value, cx: &mut VisualTestContext) {
    root.update(cx, |root, cx| root.update(Update::Fetched { key, body }, cx));
}

/// The searches sent, with the key each is answered under.
fn searches(queue: &mut RequestQueue) -> Vec<(String, String)> {
    std::iter::from_fn(|| queue.try_recv())
        .filter_map(|request| match request {
            Request::Fetch { key, route } if route.contains("/messages/search?") => {
                Some((key, route))
            }
            _ => None,
        })
        .collect()
}

fn one_search(queue: &mut RequestQueue) -> (String, String) {
    let mut sent = searches(queue);
    assert_eq!(sent.len(), 1, "{sent:?}");
    sent.remove(0)
}

/// An answer with one message for each (channel, bot).
fn found(messages: &[(Id, bool)]) -> Value {
    let message = |(at, (channel, bot)): (usize, &(Id, bool))| {
        json!([{"id": (1_581_311_190_500_000_000u64 + at as u64).to_string(),
            "channel_id": channel.to_string(), "type": 0, "content": "words",
            "author": {"id": "40", "username": "someone", "bot": bot},
            "timestamp": "2026-12-05T12:14:00Z"}])
    };
    let messages: Vec<Value> = messages.iter().enumerate().map(message).collect();
    json!({"total_results": messages.len(), "messages": messages})
}

#[gpui::test]
fn enter_in_a_filter_takes_the_person_found_by_any_name_and_searches(cx: &mut TestAppContext) {
    let (root, mut queue, cx) = root(cx);
    write(&root, "from: known h", cx);
    assert!(open_list(&root, cx));
    enter(&root, cx);
    draw(&root, cx);
    assert_eq!(text(&root, cx), "from: somebody ");
    let (_, route) = one_search(&mut queue);
    assert!(route.contains("?author_id=7&"), "{route}");
    assert!(!open_list(&root, cx), "the search closes the list");

    // A name nobody has is searched as text.
    root.update(cx, |root, cx| root.clear_search(cx));
    write(&root, "from: ghost", cx);
    enter(&root, cx);
    let (_, route) = one_search(&mut queue);
    assert!(route.contains("content=ghost&"), "{route}");
    assert!(!route.contains("author_id"), "{route}");
}

#[gpui::test]
fn a_plain_word_is_searched_by_enter_whoever_it_finds(cx: &mut TestAppContext) {
    let (root, mut queue, cx) = root(cx);
    write(&root, "known", cx);
    enter(&root, cx);
    assert_eq!(text(&root, cx), "known");
    let (_, route) = one_search(&mut queue);
    assert!(route.contains("content=known&"), "{route}");
}

#[gpui::test]
fn the_server_is_asked_for_members_once_the_typing_rests(cx: &mut TestAppContext) {
    let (root, mut queue, cx) = root(cx);
    let mut asked = |cx: &mut VisualTestContext| -> Vec<(String, u64)> {
        cx.run_until_parked();
        std::iter::from_fn(|| queue.try_recv())
            .filter_map(|request| match request {
                Request::GuildMembers { query, limit, .. } => Some((query, limit)),
                _ => None,
            })
            .collect()
    };
    write(&root, "from: so", cx);
    cx.executor().advance_clock(Duration::from_millis(150));
    assert_eq!(asked(cx), []);
    write(&root, "me", cx);
    cx.executor().advance_clock(Duration::from_millis(150));
    assert_eq!(asked(cx), []);
    cx.executor().advance_clock(Duration::from_millis(60));
    assert_eq!(asked(cx), [("some".to_owned(), 10)]);
    // Another frame of the same text asks nothing.
    draw(&root, cx);
    cx.executor().advance_clock(Duration::from_secs(1));
    assert_eq!(asked(cx), []);
}

#[gpui::test]
fn a_search_waits_for_the_one_before_it(cx: &mut TestAppContext) {
    let (root, mut queue, cx) = root(cx);
    root.update(cx, |root, cx| root.run_search("first".into(), cx));
    let (key, _) = one_search(&mut queue);
    root.update(cx, |root, cx| root.run_search("second".into(), cx));
    assert!(searches(&mut queue).is_empty());
    answer(&root, key, found(&[]), cx);
    root.update(cx, |root, cx| root.run_search("second".into(), cx));
    assert!(one_search(&mut queue).1.contains("content=second&"));
}

#[gpui::test]
fn a_search_that_failed_says_so_and_lets_the_next_one_start(cx: &mut TestAppContext) {
    let (root, mut queue, cx) = root(cx);
    root.update(cx, |root, cx| root.run_search("words".into(), cx));
    let (key, _) = one_search(&mut queue);
    let failed = json!({"ok": false, "fetch_failed": true, "status": 500, "body": null});
    answer(&root, key, failed, cx);
    root.read_with(cx, |root, _| assert_eq!(root.search_state(), places::State::Failed));
    root.update(cx, |root, cx| root.run_search("words".into(), cx));
    one_search(&mut queue);
}

#[gpui::test]
fn the_results_stand_where_the_profile_of_a_direct_message_does(cx: &mut TestAppContext) {
    let (root, mut queue, cx) = root(cx);
    let profile = |root: &Root| root.dm_profile_region_width(1280., 720.).is_some();
    root.update(cx, |root, _| {
        (root.guild, root.channel) = (None, Some(DM));
        root.show_dm_profile = true;
        root.fetched.insert("profile:9".into(), json!({"user": {"id": "9"}}));
        assert!(profile(root));
    });
    draw(&root, cx);
    root.update(cx, |root, cx| root.run_search("words".into(), cx));
    one_search(&mut queue);
    root.update(cx, |root, cx| {
        assert!(!profile(root));
        root.show_dm_profile = root.toggled_beside_search(root.show_dm_profile, cx);
        assert!(profile(root), "its button brings it back");
        assert!(!root.search_results_open());
        assert!(!root.toggled_beside_search(true, cx));
    });
}

#[gpui::test]
fn each_search_starts_with_the_newest(cx: &mut TestAppContext) {
    let (root, mut queue, cx) = root(cx);
    root.update(cx, |root, cx| root.run_search("first".into(), cx));
    let (key, _) = one_search(&mut queue);
    answer(&root, key, found(&[]), cx);
    root.update(cx, |root, cx| {
        root.search.as_mut().unwrap().sort = SortMode::MostRelevant;
        root.fetch_search(0, false, cx);
    });
    let (key, route) = one_search(&mut queue);
    assert!(route.contains("sort_by=relevance"), "{route}");
    answer(&root, key, found(&[]), cx);
    root.update(cx, |root, cx| root.run_search("second".into(), cx));
    let (_, route) = one_search(&mut queue);
    assert!(route.contains("sort_by=timestamp&sort_order=desc"), "{route}");
}

#[gpui::test]
fn a_place_without_an_index_is_asked_again(cx: &mut TestAppContext) {
    let (root, mut queue, cx) = root(cx);
    root.update(cx, |root, cx| root.run_search("words".into(), cx));
    let indexing = json!({"code": 110000, "documents_indexed": 3, "retry_after": 2});
    let mut sent = one_search(&mut queue);
    for _ in 0..5 {
        answer(&root, sent.0, indexing.clone(), cx);
        cx.executor().advance_clock(Duration::from_millis(1900));
        cx.run_until_parked();
        assert!(searches(&mut queue).is_empty());
        cx.executor().advance_clock(Duration::from_millis(200));
        cx.run_until_parked();
        let again = one_search(&mut queue);
        assert_eq!(again.1, sent.1);
        sent = again;
    }
    answer(&root, sent.0, indexing, cx);
    cx.executor().advance_clock(Duration::from_secs(60));
    cx.run_until_parked();
    assert!(searches(&mut queue).is_empty(), "five times are enough");
}

#[gpui::test]
fn every_place_keeps_its_own_search(cx: &mut TestAppContext) {
    let (root, mut queue, cx) = root(cx);
    write(&root, "here", cx);
    enter(&root, cx);
    let (first, _) = one_search(&mut queue);

    root.update(cx, |root, _| (root.guild, root.channel) = (Some(OTHER_GUILD), Some(71)));
    draw(&root, cx);
    assert_eq!(text(&root, cx), "");
    root.read_with(cx, |root, _| assert_eq!(root.search.as_ref().unwrap().shown, None));
    write(&root, "there", cx);
    enter(&root, cx);
    let (second, route) = one_search(&mut queue);
    assert!(route.starts_with(&format!("/guilds/{OTHER_GUILD}/")), "{route}");

    // The late answer goes to the search that asked for it, not to the one on show.
    answer(&root, first, found(&[(51, false)]), cx);
    root.read_with(cx, |root, _| assert!(root.is_searching()));
    answer(&root, second, found(&[]), cx);
    root.update(cx, |root, _| (root.guild, root.channel) = (Some(GUILD), Some(51)));
    draw(&root, cx);
    assert_eq!(text(&root, cx), "here");
    root.read_with(cx, |root, _| {
        assert_eq!(root.search.as_ref().unwrap().shown.as_deref(), Some("here"));
        assert_eq!(root.fetched.get(RESULTS_KEY).and_then(total_of), Some(1));
    });
    assert!(searches(&mut queue).is_empty(), "nothing is asked again");
}

/// The panel alone.
struct Panel(Entity<Root>);

impl gpui::Render for Panel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = self.0.update(cx, |root, cx| root.search_panel(cx));
        div().size_full().flex().children(panel)
    }
}

fn panel(cx: &mut TestAppContext) -> (Entity<Root>, RequestQueue, &mut VisualTestContext) {
    let (requests, queue) = request_channel();
    let (updates, _) = tokio::sync::mpsc::unbounded_channel();
    let mut made = None;
    let (_, cx) = cx.add_window_view(|_, cx| {
        let root = cx.new(|cx| Root::new(requests, updates, cx));
        cx.observe(&root, |_, _, cx| cx.notify()).detach();
        made = Some(root.clone());
        Panel(root)
    });
    let root = made.unwrap();
    root.update_in(cx, |root, window, cx| {
        stores(&mut root.stores);
        root.guild = Some(GUILD);
        root.channel = Some(51);
        root.focus_search(window, cx);
    });
    (root, queue, cx)
}

/// The list alone.
struct List(Entity<Root>);

impl gpui::Render for List {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (list, place) = self.0.update(cx, |root, cx| {
            root.search_field(window, cx);
            let place = root.anchor_probe("header-search").into_any_element();
            (root.search_popout(window, cx), place)
        });
        let field = div().relative().w(px(400.)).h(px(32.)).child(place);
        div().size_full().child(field).children(list)
    }
}

#[gpui::test]
fn a_picture_on_its_way_keeps_its_place_and_is_asked_for(cx: &mut TestAppContext) {
    let (requests, _queue) = request_channel();
    let (updates, _) = tokio::sync::mpsc::unbounded_channel();
    let mut made = None;
    let (_, cx) = cx.add_window_view(|_, cx| {
        let root = cx.new(|cx| Root::new(requests, updates, cx));
        cx.observe(&root, |_, _, cx| cx.notify()).detach();
        made = Some(root.clone());
        List(root)
    });
    let root = made.unwrap();
    root.update_in(cx, |root, window, cx| {
        stores(&mut root.stores);
        root.guild = Some(GUILD);
        root.channel = Some(51);
        root.focus_search(window, cx);
    });
    write(&root, "from: known h", cx);
    root.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    let place = cx.debug_bounds("search-picture").expect("the place");
    assert_eq!(place.size, gpui::size(px(20.), px(20.)));
    root.read_with(cx, |root, _| {
        let user = root.search_person(7).unwrap();
        let (key, _) = root.guild_avatar_source(user);
        let wanted = root.images.take_wants();
        assert!(root.requested.contains(&key) || wanted.iter().any(|(known, _)| *known == key));
    });
}

fn press(selector: &'static str, cx: &mut VisualTestContext) {
    let at = cx.debug_bounds(selector).expect(selector).center();
    cx.simulate_mouse_move(at, None, Modifiers::default());
    cx.simulate_click(at, Modifiers::default());
    cx.run_until_parked();
}

#[gpui::test]
fn many_bots_bring_up_the_filter_for_people(cx: &mut TestAppContext) {
    let (root, mut queue, cx) = panel(cx);
    let search = |bots: usize, people: usize, queue: &mut RequestQueue, cx: &mut VisualTestContext| {
        root.update(cx, |root, cx| root.run_search("words".into(), cx));
        let (key, _) = one_search(queue);
        let of = |count, bot| std::iter::repeat_n((51, bot), count);
        let messages: Vec<_> = of(bots, true).chain(of(people, false)).collect();
        answer(&root, key, found(&messages), cx);
        cx.run_until_parked();
        cx.debug_bounds("search-bots-hint").is_some()
    };
    assert!(!search(9, 0, &mut queue, cx), "nine results are too few");
    assert!(!search(8, 3, &mut queue, cx), "under three quarters");
    assert!(search(9, 3, &mut queue, cx));
    root.update(cx, |root, cx| {
        let field = root.search.as_ref().unwrap().field.clone();
        field.update(cx, |field, _| field.set_text("words"));
        root.leave_out_bots(cx);
    });
    assert_eq!(text(&root, cx), "words authorType: user ");
    let (key, route) = one_search(&mut queue);
    assert!(route.contains("content=words&author_type=user&"), "{route}");
    answer(&root, key, found(&[(51, true); 12]), cx);
    cx.run_until_parked();
    assert!(cx.debug_bounds("search-bots-hint").is_none(), "the filter is there");
}

#[gpui::test]
fn results_stand_under_the_channels_that_are_known(cx: &mut TestAppContext) {
    let (root, mut queue, cx) = panel(cx);
    root.update(cx, |root, cx| root.run_search("words".into(), cx));
    let (key, _) = one_search(&mut queue);
    answer(&root, key, found(&[(99, false)]), cx);
    cx.run_until_parked();
    assert!(cx.debug_bounds("search-group").is_none(), "an unknown channel");
    assert!(cx.debug_bounds("search-result").is_none());

    root.update(cx, |root, cx| root.run_search("more".into(), cx));
    let (key, _) = one_search(&mut queue);
    let mut body = found(&[(80, false)]);
    body["threads"] = json!([{"id": "80", "name": "a thread", "parent_id": "51"}]);
    answer(&root, key, body, cx);
    root.update(cx, |root, _| root.channel = Some(52));
    cx.run_until_parked();
    assert!(cx.debug_bounds("search-result-spoiler").is_none());
    // The channel of a thread opens from its line.
    press("search-group-parent", cx);
    root.read_with(cx, |root, _| assert_eq!(root.channel, Some(51)));

    root.update(cx, |root, cx| root.run_search("last".into(), cx));
    let (key, _) = one_search(&mut queue);
    answer(&root, key, found(&[(52, false)]), cx);
    cx.run_until_parked();
    assert!(cx.debug_bounds("search-result-spoiler").is_some(), "a spoiler channel");
}

#[gpui::test]
fn the_settings_of_a_direct_message_move_the_search_to_all_of_them(cx: &mut TestAppContext) {
    let (root, mut queue, cx) = panel(cx);
    root.update(cx, |root, _| {
        root.guild = None;
        root.channel = Some(DM);
    });
    draw(&root, cx);
    write(&root, "words", cx);
    enter(&root, cx);
    let (key, route) = one_search(&mut queue);
    assert!(route.starts_with(&format!("/channels/{DM}/messages/search?")), "{route}");
    answer(&root, key, found(&[(DM, false)]), cx);
    cx.run_until_parked();
    press("search-settings", cx);
    press("search-settings-1", cx);
    let posted = std::iter::from_fn(|| queue.try_recv()).any(|request| {
        matches!(&request, Request::Rest { route, body: Some(body), .. }
            if route == DMS_TABS_ROUTE && body["tabs"]["messages"]["content"] == "words")
    });
    assert!(posted, "the same words in every conversation");
    root.read_with(cx, |root, _| {
        assert!(root.search_all_dms());
        assert_eq!(root.search.as_ref().unwrap().place, Some(suggest::Place::Dms));
    });
}
