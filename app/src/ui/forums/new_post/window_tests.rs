//! The form drawn in a window, with its popouts over it.
use super::*;
use crate::net::{Request, request_channel};
use gpui::{Bounds, ClipboardEntry, Pixels, Render, TestAppContext, VisualTestContext};
use std::path::Path;

const GUILD: Id = 100;
const FORUM: Id = 106;
const TEXT: Id = 101;

struct Host(Entity<Root>);

impl Render for Host {
    fn render(&mut self, window: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        motion::begin_frame(true);
        let size = window.viewport_size();
        let (column, layer, popout) = self.0.update(cx, |root, cx| {
            root.viewport = (size.width.into(), size.height.into());
            let channel = root.forum_channel(FORUM).cloned().unwrap();
            let page = root.page_width_for(root.viewport.0);
            let column = root.forum_column(channel, None, window, cx);
            (
                div().w(px(page)).h(px(600.)).flex().child(column),
                root.forum_layer(cx),
                root.post_media_popout(cx),
            )
        });
        div()
            .size_full()
            .relative()
            .child(column)
            .children(layer)
            .children(popout)
    }
}

/// Runs `test` on the page of a forum with `tags` tags where the account, not the owner, has `permissions`.
fn on_forum(
    kind: u64,
    permissions: u64,
    tags: usize,
    test: fn(&Entity<Root>, &mut crate::net::RequestQueue, &mut VisualTestContext),
) {
    std::thread::Builder::new()
        .stack_size(128 << 20)
        .spawn(move || {
            let mut app = TestAppContext::single();
            let (requests, mut queue) = request_channel();
            let (updates, _) = tokio::sync::mpsc::unbounded_channel();
            let root = app.new(|cx| Root::new(requests, updates, cx));
            root.update(&mut app, |root, _| {
                root.stores.dispatch(
                    "READY",
                    &json!({
                        "user": {"id": "1", "username": "me"},
                        "guilds": [{
                            "id": GUILD.to_string(),
                            "properties": {"name": "guild", "owner_id": "999"},
                            "roles": [{"id": GUILD.to_string(), "name": "@everyone",
                                "permissions": permissions.to_string()}],
                            "channels": [
                                {"id": TEXT.to_string(), "type": 0, "name": "general"},
                                {"id": FORUM.to_string(), "type": kind, "name": "forum", "topic": "Be kind",
                                    "available_tags": (0..tags).map(|tag| json!({
                                        "id": (700 + tag).to_string(), "name": format!("Some tag {tag}")
                                    })).collect::<Vec<_>>()},
                            ],
                        }],
                    }),
                );
                root.guild = Some(GUILD);
                root.channel = Some(FORUM);
            });
            let shown = root.clone();
            let (_, cx) = app.add_window_view(|_, cx| {
                cx.observe(&shown, |_, _, cx| cx.notify()).detach();
                Host(shown)
            });
            cx.run_until_parked();
            test(&root, &mut queue, cx);
            app.run_until_parked();
            app.update(|cx| cx.quit());
            app.run_until_parked();
        })
        .unwrap()
        .join()
        .unwrap();
}

const MEMBER: u64 = dc_state::permissions::VIEW_CHANNEL | SEND_MESSAGES | ATTACH_FILES;

fn open_form(root: &Entity<Root>, cx: &mut VisualTestContext) {
    cx.update(|window, cx| root.update(cx, |root, cx| root.open_forum_post(FORUM, window, cx)));
    cx.run_until_parked();
}

fn write(root: &Entity<Root>, title: &str, body: &str, cx: &mut VisualTestContext) {
    root.update(cx, |root, cx| {
        let form = root.post_form(FORUM).unwrap();
        let (name, text) = (form.title.clone(), form.body.clone());
        name.update(cx, |field, _| field.set_text(title));
        text.update(cx, |field, _| field.set_text(body));
        cx.notify();
    });
    cx.run_until_parked();
}

fn bounds(cx: &mut VisualTestContext, selector: &'static str) -> Bounds<Pixels> {
    cx.debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is not drawn"))
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let at = bounds(cx, selector).center();
    cx.simulate_mouse_move(at, None, Default::default());
    cx.simulate_click(at, Default::default());
    cx.run_until_parked();
}

/// A 2 by 1 picture on disk.
fn picture(name: &str) -> PathBuf {
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(2, 1)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    crate::upload_flow::test_server::fixture(name, bytes.get_ref())
}

fn copied(paths: &[&Path]) -> ClipboardItem {
    ClipboardItem {
        entries: vec![ClipboardEntry::ExternalPaths(ExternalPaths(
            paths.iter().map(|path| path.to_path_buf()).collect(),
        ))],
    }
}

fn names(root: &Entity<Root>, cx: &mut VisualTestContext) -> Vec<String> {
    root.read_with(cx, |root, _| {
        assert!(root.pending_files.is_empty(), "a composer took the files");
        root.post_files(FORUM)
            .iter()
            .map(|file| file.name.clone())
            .collect()
    })
}

fn creates(queue: &mut crate::net::RequestQueue) -> Vec<Request> {
    std::iter::from_fn(|| queue.try_recv())
        .filter(|request| match request {
            Request::CreatePost { .. } => true,
            Request::Rest { key, .. } => key
                .as_deref()
                .is_some_and(|key| key.starts_with("forum-create:")),
            _ => false,
        })
        .collect()
}

#[test]
fn a_paste_joins_the_post_and_no_composer() {
    on_forum(15, MEMBER, 0, |root, _, cx| {
        let (cat, dog) = (picture("paste-cat.png"), picture("paste-dog.png"));
        let notes = crate::upload_flow::test_server::fixture("paste-notes.txt", b"notes");
        let both = copied(&[&cat, &dog]);
        open_form(root, cx);
        let (title, body) = root.read_with(cx, |root, _| {
            let form = root.post_form(FORUM).unwrap();
            (form.title.clone(), form.body.clone())
        });
        // The title has the keyboard first, and takes one picture and nothing else.
        let focused =
            cx.update(|window, cx| root.update(cx, |root, cx| root.focused_post_field(window, cx)));
        assert_eq!(focused.as_ref(), Some(&title));
        root.update(cx, |root, cx| {
            assert!(!root.paste_into_post(&title, &copied(&[&notes]), cx));
        });
        cx.write_to_clipboard(copied(&[&cat, &dog]));
        let keys = if cfg!(target_os = "macos") {
            "cmd-v"
        } else {
            "ctrl-v"
        };
        let paste = gpui::Keystroke::parse(keys).unwrap();
        cx.update(|window, cx| {
            root.update(cx, |root, cx| {
                assert!(!root.composer_key(&paste, true, window, cx));
                assert!(root.composer_key(&paste, false, window, cx));
            });
        });
        assert_eq!(names(root, cx).len(), 1);
        root.update(cx, |root, cx| {
            assert!(root.paste_into_post(&body, &both, cx));
            // Text is left to the field, and so is a paste into a field that is not the form's.
            let text = ClipboardItem::new_string("hello".to_owned());
            assert!(!root.paste_into_post(&body, &text, cx));
            let composer = root.composer.clone();
            assert!(!root.paste_into_post(&composer, &both, cx));
        });
        assert_eq!(names(root, cx).len(), 3);
    });
}

#[test]
fn files_dropped_on_the_page_open_the_form_and_join_the_post() {
    on_forum(15, MEMBER, 0, |root, _, cx| {
        let cat = picture("drop-cat.png");
        let dropped = ExternalPaths([cat].into_iter().collect());
        let taken = cx.update(|window, cx| {
            root.update(cx, |root, cx| root.drop_files_on_post(&dropped, window, cx))
        });
        assert!(taken);
        assert_eq!(names(root, cx).len(), 1);
        // The page of a text channel leaves the drop to its composer.
        root.update(cx, |root, _| root.channel = Some(TEXT));
        let taken = cx.update(|window, cx| {
            root.update(cx, |root, cx| root.drop_files_on_post(&dropped, window, cx))
        });
        assert!(!taken);
        root.update(cx, |root, _| root.channel = Some(FORUM));
    });
}

#[test]
fn a_member_who_may_not_attach_files_has_no_tile_and_no_paste_or_drop() {
    on_forum(15, MEMBER & !ATTACH_FILES, 0, |root, _, cx| {
        let cat = picture("refused-cat.png");
        open_form(root, cx);
        assert!(cx.debug_bounds("forum-add-media").is_none());
        let body = root.read_with(cx, |root, _| root.post_form(FORUM).unwrap().body.clone());
        root.update(cx, |root, cx| {
            assert!(!root.paste_into_post(&body, &copied(&[&cat]), cx));
        });
        let dropped = ExternalPaths([cat].into_iter().collect());
        let taken = cx.update(|window, cx| {
            root.update(cx, |root, cx| root.drop_files_on_post(&dropped, window, cx))
        });
        assert!(taken, "the drop went on to a composer");
        assert!(names(root, cx).is_empty());
    });
    on_forum(15, MEMBER, 0, |root, _, cx| {
        open_form(root, cx);
        let (form, tile) = (bounds(cx, "forum-new-post"), bounds(cx, "forum-add-media"));
        assert_eq!(tile.size, gpui::size(px(78.), px(78.)));
        assert_eq!(form.right() - tile.right(), px(9.));
        assert_eq!(tile.top() - form.top(), px(9.));
    });
}

#[test]
fn enter_in_the_title_posts_or_says_what_is_missing() {
    on_forum(15, MEMBER, 0, |root, queue, cx| {
        let enter = |cx: &mut VisualTestContext| {
            cx.simulate_keystrokes("enter");
            cx.run_until_parked();
        };
        open_form(root, cx);
        assert!(cx.debug_bounds("forum-post-no-title").is_none());
        enter(cx);
        assert!(creates(queue).is_empty());
        assert!(cx.debug_bounds("forum-post-no-title").is_some());
        assert!(cx.debug_bounds("forum-post-no-message").is_some());
        // Each line goes with what it asked for.
        write(root, "A title", "", cx);
        assert!(cx.debug_bounds("forum-post-no-title").is_none());
        assert!(cx.debug_bounds("forum-post-no-message").is_some());
        write(root, "A title", "A message", cx);
        assert!(cx.debug_bounds("forum-post-no-message").is_none());
        enter(cx);
        assert_eq!(creates(queue).len(), 1);
    });
}

#[test]
fn a_post_with_a_picture_and_no_text_goes_out_with_its_file_and_survives_a_failure() {
    on_forum(15, MEMBER, 0, |root, queue, cx| {
        let cat = picture("post-cat.png");
        open_form(root, cx);
        write(root, "A title", "", cx);
        click(cx, "forum-submit-post");
        assert!(
            creates(queue).is_empty(),
            "a post without text or file went out"
        );
        let body = root.read_with(cx, |root, _| root.post_form(FORUM).unwrap().body.clone());
        root.update(cx, |root, cx| {
            assert!(root.paste_into_post(&body, &copied(&[&cat]), cx));
        });
        cx.run_until_parked();
        click(cx, "forum-submit-post");
        let sent = creates(queue);
        let [
            Request::CreatePost {
                key,
                channel,
                body,
                files,
                thumbnail,
            },
        ] = sent.as_slice()
        else {
            panic!("not one post with files: {}", sent.len());
        };
        assert_eq!((key.as_str(), *channel), ("forum-create:106", FORUM));
        assert_eq!(body["name"], "A title");
        assert_eq!(body["message"]["content"], "");
        assert_eq!((files.len(), *thumbnail), (1, false));
        assert_eq!(files[0].path, cat);

        // While it is on its way a second press sends nothing.
        click(cx, "forum-submit-post");
        assert!(creates(queue).is_empty());

        // The upload is refused: the dialog says so and the form keeps its text and its file.
        let refused = json!({"ok": false, "status": 413, "upload": true, "body": {"code": 40005}});
        root.update(cx, |root, cx| {
            assert!(root.forum_fetched("forum-create:106", &refused, cx));
            assert!(root.upload_error.take().is_some());
            let form = root.post_form(FORUM).unwrap();
            assert!(!form.sending);
            assert_eq!(form.title.read(cx).text(), "A title");
        });
        assert_eq!(names(root, cx).len(), 1);

        // The request itself fails: the form says so, and Post works again.
        click(cx, "forum-submit-post");
        assert_eq!(creates(queue).len(), 1);
        let failed = json!({"ok": false, "status": 500, "body": {}});
        root.update(cx, |root, cx| {
            assert!(root.forum_fetched("forum-create:106", &failed, cx));
            assert!(root.upload_error.is_none());
        });
        cx.run_until_parked();
        bounds(cx, "forum-post-error");
        assert_eq!(names(root, cx).len(), 1);
        click(cx, "forum-submit-post");
        assert_eq!(creates(queue).len(), 1);
    });
}

#[test]
fn the_eleventh_file_is_refused_and_the_others_stay() {
    on_forum(15, MEMBER, 0, |root, _, cx| {
        let cat = picture("many-cat.png");
        open_form(root, cx);
        let body = root.read_with(cx, |root, _| root.post_form(FORUM).unwrap().body.clone());
        root.update(cx, |root, cx| {
            root.paste_into_post(&body, &copied(&[cat.as_path(); 10]), cx);
            assert!(root.upload_error.is_none());
            root.paste_into_post(&body, &copied(&[&cat]), cx);
            assert!(root.upload_error.take().is_some());
        });
        assert_eq!(names(root, cx).len(), 10);
    });
}

#[test]
fn the_row_of_files_opens_over_the_tile_and_closes_when_the_pointer_leaves() {
    on_forum(15, MEMBER, 0, |root, _, cx| {
        let (cat, dog) = (picture("row-cat.png"), picture("row-dog.png"));
        open_form(root, cx);
        let body = root.read_with(cx, |root, _| root.post_form(FORUM).unwrap().body.clone());
        root.update(cx, |root, cx| {
            root.paste_into_post(&body, &copied(&[&cat, &dog]), cx);
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("forum-media-row").is_none());
        let tile = bounds(cx, "forum-media-tile");
        cx.simulate_mouse_move(tile.center(), None, Default::default());
        cx.run_until_parked();
        let row = bounds(cx, "forum-media-row");
        assert_eq!(row.right() - tile.right(), px(8.));
        assert_eq!(tile.top() - row.top(), px(8.));
        // Two cards of 80, "Add Media" of 78, 8px between and around them, and the border.
        assert_eq!(row.size, gpui::size(px(272.), px(98.)));

        let card = bounds(cx, "forum-media-0").center();
        cx.simulate_mouse_move(card, None, Default::default());
        cx.run_until_parked();
        click(cx, "forum-media-spoiler-0");
        assert!(names(root, cx)[0].starts_with("SPOILER_"));
        click(cx, "forum-media-remove-0");
        assert_eq!(names(root, cx).len(), 1);
        assert!(names(root, cx)[0].ends_with("row-dog.png"));

        cx.simulate_mouse_move(point(px(100.), px(500.)), None, Default::default());
        cx.run_until_parked();
        assert!(cx.debug_bounds("forum-media-row").is_none());
        bounds(cx, "forum-media-tile");
    });
}

#[test]
fn tags_that_do_not_fit_are_behind_see_more_tags() {
    on_forum(15, MEMBER, 2, |root, _, cx| {
        open_form(root, cx);
        bounds(cx, "forum-create-tag-701");
        assert!(cx.debug_bounds("forum-more-tags").is_none());
    });
    on_forum(15, MEMBER, 40, |root, _, cx| {
        open_form(root, cx);
        let (form, more) = (bounds(cx, "forum-new-post"), bounds(cx, "forum-more-tags"));
        assert!(more.right() <= form.right() - px(9.));
        assert_eq!(bounds(cx, "forum-post-tags").size.height, px(32.));
        assert!(cx.debug_bounds("forum-create-tag-739").is_none());
        click(cx, "forum-more-tags");
        bounds(cx, "forum-post-tag-list");
        root.update(cx, |root, cx| {
            let form = root.post_form(FORUM).unwrap();
            let search = form.tag_search.as_ref().unwrap().0.clone();
            search.update(cx, |search, _| search.set_text("TAG 39"));
            cx.notify();
        });
        cx.run_until_parked();
        click(cx, "forum-tag-row-739");
        assert!(cx.debug_bounds("forum-post-tag-list").is_none());
        root.read_with(cx, |root, _| {
            assert_eq!(root.post_form(FORUM).unwrap().tags, BTreeSet::from([739]));
        });
    });
}

#[test]
fn a_media_post_sends_its_thumbnail_first() {
    on_forum(16, MEMBER, 0, |root, queue, cx| {
        let (cat, cover) = (picture("media-cat.png"), picture("media-cover.png"));
        open_form(root, cx);
        assert!(cx.debug_bounds("forum-add-media").is_none());
        let empty = bounds(cx, "forum-thumbnail");
        assert_eq!(empty.size, gpui::size(px(153.), px(86.)));
        write(root, "A title", "", cx);
        root.update(cx, |root, cx| {
            root.attach_files_to_post(FORUM, vec![cat.clone()], false, cx);
            root.attach_files_to_post(FORUM, vec![cover.clone()], true, cx);
        });
        cx.run_until_parked();
        // The strip shows the file, not the thumbnail.
        bounds(cx, "forum-media-0");
        assert!(cx.debug_bounds("forum-media-1").is_none());
        click(cx, "forum-submit-post");
        let sent = creates(queue);
        let [
            Request::CreatePost {
                files, thumbnail, ..
            },
        ] = sent.as_slice()
        else {
            panic!("not one post with files");
        };
        assert!(*thumbnail);
        let paths: Vec<_> = files.iter().map(|file| file.path.clone()).collect();
        assert_eq!(paths, [cover, cat]);
    });
}
