//! Click the floating echo pill with something clickable behind it.
use super::Root;
use crate::net::{Request, request_channel};
use gpui::{Entity, IntoElement, Render, TestAppContext, Window, div, point, prelude::*, px};
use std::time::Instant;

struct Host {
    root: Entity<Root>,
    behind: usize,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let layer = self
            .root
            .update(cx, |root, cx| root.soundboard_echo_layer(cx));
        div()
            .size_full()
            .relative()
            .child(
                div()
                    .id("behind")
                    .absolute()
                    .size_full()
                    .on_click(cx.listener(|this, _, _, _| this.behind += 1)),
            )
            .children(layer)
    }
}

fn window_test(test: fn(&mut TestAppContext)) {
    std::thread::Builder::new()
        .stack_size(128 << 20)
        .spawn(move || {
            let mut app = TestAppContext::single();
            test(&mut app);
            app.run_until_parked();
            app.update(|cx| cx.quit());
            app.run_until_parked();
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn a_click_on_the_pill_stays_on_the_pill() {
    window_test(|app| {
        let (requests, mut queue) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let root = app.new(|cx| Root::new(requests, updates, cx));
        root.update(app, |root, _| {
            root.soundboard_echo.record_play(
                7,
                "s1".into(),
                "Airhorn".into(),
                "0".into(),
                None,
                None,
                false,
                2,
                2,
                false,
                Instant::now(),
            );
        });
        let shown = root.clone();
        let (host, cx) = app.add_window_view(|_, _| Host {
            root: shown,
            behind: 0,
        });
        cx.run_until_parked();
        while queue.try_recv().is_some() {}

        let pill = cx
            .debug_bounds("soundboard-echo-pill-s1")
            .expect("no echo pill");
        cx.simulate_click(pill.center(), Default::default());
        cx.run_until_parked();
        let mut plays = 0;
        while let Some(request) = queue.try_recv() {
            if let Request::Rest { route, .. } = request {
                plays += usize::from(route == "/channels/7/send-soundboard-sound");
            }
        }
        assert_eq!(plays, 1);
        host.read_with(cx, |host, _| assert_eq!(host.behind, 0));

        // Beside the row the click reaches what is there.
        cx.simulate_click(
            point(px(20.), pill.center().y),
            Default::default(),
        );
        cx.run_until_parked();
        host.read_with(cx, |host, _| assert_eq!(host.behind, 1));
    });
}
