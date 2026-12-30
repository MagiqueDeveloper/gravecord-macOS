//! Dialogs in a window lower than they are: they shrink to it and scroll, so their buttons stay in reach.
use super::Root;
use crate::harness::overflow::faults;
use crate::net::request_channel;
use gpui::{
    AnyElement, Context, Entity, IntoElement, Render, TestAppContext, Window, div, prelude::*, px,
    size,
};

type Open = fn(&mut Root, &mut Context<Root>);
type Layer = fn(&mut Root, &mut Window, &mut Context<Root>) -> Option<AnyElement>;

struct Host {
    root: Entity<Root>,
    layer: Layer,
}

impl Render for Host {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let layer = self
            .root
            .update(cx, |root, cx| (self.layer)(root, window, cx));
        div().size_full().relative().children(layer)
    }
}

fn check(app: &mut TestAppContext) {
    let dialogs: [(&str, Open, Layer); 13] = [
        (
            "accept invite",
            |root, cx| drop(root.script_accept_invite("valid", cx)),
            |root, _, cx| root.accept_invite_modal_layer(cx),
        ),
        (
            "changelog",
            |root, cx| drop(root.script_changelog("loaded", cx)),
            |root, _, cx| root.changelog_modal_layer(cx),
        ),
        (
            "premium uncancel",
            |root, cx| drop(root.script_premium_uncancel("modal", cx)),
            |root, _, cx| root.premium_uncancel_layer(cx),
        ),
        (
            "server shop",
            |root, cx| drop(root.script_server_shop("products", cx)),
            |root, _, cx| root.server_shop_modal_layer(cx),
        ),
        (
            "server shop product",
            |root, cx| drop(root.script_server_shop("product-info", cx)),
            |root, _, cx| root.server_shop_modal_layer(cx),
        ),
        (
            "family disconnect",
            |root, cx| drop(root.script_family_disconnect_link("open", cx)),
            |root, _, cx| root.family_center_disconnect_link_modal(cx),
        ),
        (
            "family downtime",
            |root, cx| drop(root.script_family_downtime("edit", cx)),
            |root, _, cx| root.family_center_downtime_modal(cx),
        ),
        (
            "monetization terms",
            |root, cx| drop(root.script_monetization_terms("error", cx)),
            |root, _, cx| root.monetization_terms_layer(cx),
        ),
        (
            "safety tools",
            |root, cx| drop(root.script_safety_tools("actions", cx)),
            |root, _, cx| root.safety_tools_layer(cx),
        ),
        (
            "violation appeal",
            |root, cx| drop(root.script_violation_appeal("signal", cx)),
            |root, window, cx| root.violation_appeal_modal_layer(window, cx),
        ),
        (
            "orb wallet",
            |root, cx| drop(root.script_orb_wallet("active", cx)),
            |root, _, cx| root.orb_wallet_layer(cx),
        ),
        (
            "monetization eligibility",
            |root, cx| drop(root.script_monetization_eligibility(cx)),
            |root, _, cx| root.monetization_eligibility_layer(cx),
        ),
        (
            "checkout review",
            |root, cx| drop(root.script_shop_checkout_review("open", cx)),
            |root, _, cx| root.shop_checkout_review_layer(cx),
        ),
    ];
    let mut out = Vec::new();
    for (name, open, layer) in dialogs {
        let (requests, _queue) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let root = app.new(|cx| Root::new(requests, updates, cx));
        root.update(app, open);
        let (_, cx) = app.add_window_view(|_, _| Host { root, layer });
        cx.simulate_resize(size(px(940.), px(300.)));
        cx.run_until_parked();
        out.extend(
            faults(cx)
                .into_iter()
                .filter(|line| line.starts_with("window"))
                .map(|line| format!("{name}: {line}")),
        );
    }
    assert!(out.is_empty(), "{out:#?}");
}

/// The buttons of the monetization terms stay whole, however low the window is.
fn check_terms_buttons(app: &mut TestAppContext) {
    for height in [600., 400.] {
        let (requests, _queue) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let root = app.new(|cx| Root::new(requests, updates, cx));
        root.update(app, |root, cx| {
            root.script_monetization_terms("error", cx);
        });
        let (_, cx) = app.add_window_view(|_, _| Host {
            root,
            layer: |root, _, cx| root.monetization_terms_layer(cx),
        });
        cx.simulate_resize(size(px(940.), px(height)));
        cx.run_until_parked();
        let accept = cx
            .debug_bounds("monetization-terms-accept")
            .expect("the button");
        assert_eq!(accept.size.height, px(36.), "{height}");
        // 8px to the window's edge, the card's border and the footer's 14px.
        assert!(accept.bottom() <= px(height - 22.), "{height}: {accept:?}");
    }
}

#[test]
fn the_buttons_of_the_monetization_terms_stay_in_view() {
    run(check_terms_buttons);
}

#[test]
fn a_dialog_higher_than_the_window_shrinks_to_it() {
    run(check);
}

fn run(check: fn(&mut TestAppContext)) {
    std::thread::Builder::new()
        .stack_size(128 << 20)
        .spawn(move || {
            let mut app = TestAppContext::single();
            check(&mut app);
            app.run_until_parked();
            app.update(|cx| cx.quit());
            app.run_until_parked();
        })
        .unwrap()
        .join()
        .unwrap();
}
