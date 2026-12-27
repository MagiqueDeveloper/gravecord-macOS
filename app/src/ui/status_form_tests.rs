//! Someone online on their phone alone has the phone in place of the round status on every avatar the official client
//! gives `isMobile` to, not only on the rows of the DM list.
use super::Root;
use super::jump::first_page_tests::root;
use super::member_avatars::Size;
use dc_state::Id;
use gpui::{Entity, VisualTestContext};
use serde_json::json;
use std::sync::Arc;

const OTHER: Id = 14;
const DM: Id = 501;

fn picture() -> Arc<gpui::Image> {
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(16, 16, image::Rgba([90, 90, 90, 255]))
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    Arc::new(gpui::Image::from_bytes(
        gpui::ImageFormat::Png,
        bytes.into_inner(),
    ))
}

/// The other person of the DM is a friend, online with `clients`, and their picture is in.
fn online(root: &Entity<Root>, cx: &mut VisualTestContext, clients: serde_json::Value) {
    root.update(cx, |root, cx| {
        root.stores.dispatch(
            "RELATIONSHIP_ADD",
            &json!({"id": OTHER.to_string(), "type": 1,
                    "user": {"id": OTHER.to_string(), "username": "other"}}),
        );
        root.stores.dispatch(
            "PRESENCE_UPDATE",
            &json!({"user": {"id": OTHER.to_string()}, "status": "online", "activities": [],
                    "client_status": clients}),
        );
        let user = root.stores.users.get(&OTHER).unwrap().clone();
        root.images
            .insert(super::avatar_source(&user).0, picture());
        cx.notify();
    });
    cx.run_until_parked();
}

fn painted(
    root: &Entity<Root>,
    cx: &mut VisualTestContext,
    size: Size,
    scope: &'static str,
) -> Option<&'static str> {
    root.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    root.update(cx, |root, _| {
        root.member_avatars
            .borrow()
            .painted_status_for_test(OTHER, size, scope)
    })
}

#[test]
fn the_dm_header_draws_the_phone_as_the_dm_list_does() {
    for (clients, shape) in [
        (json!({"mobile": "online"}), "mobile"),
        (json!({"desktop": "online", "mobile": "online"}), "online"),
    ] {
        with_window_for(clients, move |root, cx| {
            root.update(cx, |root, cx| {
                root.select_home(Some(DM));
                cx.notify();
            });
            assert_eq!(painted(root, cx, Size::Small20, "dm-header"), Some(shape));
        });
    }
}

#[test]
fn the_quick_switcher_the_friends_popout_and_share_profile_draw_the_phone() {
    with_window_for(json!({"mobile": "online"}), |root, cx| {
        root.update(cx, |root, _| root.friends_popout.open = true);
        assert_eq!(
            painted(root, cx, Size::Member, "friends-popout"),
            Some("mobile")
        );
        root.update_in(cx, |root, window, cx| {
            root.friends_popout.open = false;
            root.open_quick_switcher(window, cx);
        });
        cx.run_until_parked();
        cx.simulate_input("other");
        assert_eq!(
            painted(root, cx, Size::Small20, "quickswitcher"),
            Some("mobile")
        );
        root.update_in(cx, |root, window, cx| {
            root.quick_switcher = None;
            let user = root.stores.users.get(&OTHER).unwrap().clone();
            root.open_share_profile(user, window, cx);
        });
        assert_eq!(
            painted(root, cx, Size::Chat, "share-profile"),
            Some("mobile")
        );
    });
}

/// `test` on a window whose DM partner is online with `clients`.
fn with_window_for(
    clients: serde_json::Value,
    test: impl FnOnce(&Entity<Root>, &mut VisualTestContext) + Send + 'static,
) {
    std::thread::Builder::new()
        .stack_size(256 << 20)
        .spawn(move || {
            let mut cx = gpui::TestAppContext::single();
            {
                let (root, _queue, cx) = root(&mut cx);
                online(&root, cx, clients);
                test(&root, cx);
            }
            cx.run_until_parked();
            cx.update(|cx| cx.quit());
            cx.run_until_parked();
        })
        .unwrap()
        .join()
        .unwrap();
}
