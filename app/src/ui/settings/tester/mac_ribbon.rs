//! Mac-only presentation of the same updater and channel actions as the title bar.
use super::*;
use gpui::{ObjectFit, img, rgb, rgba};

const SHOWN: usize = 3;

fn ribbon(current: &Version) -> gpui::Div {
    let subtitle = version_subtitle(
        current,
        updater::tester_build(),
        crate::provenance::BUILD_DATE,
    )
    .replace(" stable", " Stable")
    .replace(" nightly", " Nightly")
    .replace(", ", " · ");
    div()
        .relative()
        .overflow_hidden()
        .rounded(px(16.))
        .bg(rgb(0x191a38))
        .child(
            img("branding/gravecord/ui/mac_ribbon.svg")
                .absolute()
                .inset_0()
                .size_full()
                .object_fit(ObjectFit::Cover)
                .rounded(px(16.)),
        )
        .child(
            div()
                .relative()
                .min_h(px(144.))
                .px(px(28.))
                .py(px(22.))
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(16.))
                .text_color(gpui::white())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(16.))
                        .child(
                            div()
                                .flex_none()
                                .size(px(68.))
                                .rounded(px(16.))
                                .bg(rgb(0x5865f2))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    svg()
                                        .path("branding/gravecord/ui/rail_home.svg")
                                        .size(px(44.)),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(5.))
                                .child(
                                    div()
                                        .text_size(px(30.))
                                        .line_height(px(34.))
                                        .font_weight(FontWeight(700.))
                                        .child(crate::branding::PRODUCT_NAME),
                                )
                                .child(subtle(subtitle).text_color(rgb(0xe1e3ff))),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .h(px(42.))
                        .pl(px(11.))
                        .pr(px(15.))
                        .rounded_full()
                        .border_1()
                        .border_color(rgba(0xffffff45))
                        .bg(rgba(0x141637a0))
                        .font_weight(FontWeight(600.))
                        .text_size(px(18.))
                        .child(svg().path("icons/apple.svg").size(px(24.)))
                        .child("macOS"),
                ),
        )
}

fn status(
    state: &State,
    status: &updater::Status,
    view: &UpdaterView,
) -> (&'static str, String, &'static str) {
    let note = || view.note.clone().unwrap_or_default();
    match state {
        State::Ready { version }
            if status.progress.is_none() && !status.checking && status.error.is_none() =>
        {
            let mut detail = format!("Restart to install version {version}.");
            if let Some(time) = status.last_checked {
                detail.push(' ');
                detail.push_str(&checked_at(time));
            }
            ("Update ready", detail, "lb_download")
        }
        State::Ready { .. } => ("Update ready", note(), "lb_download"),
        State::Downloading { .. } => ("Downloading update…", note(), "lb_download"),
        State::NotAvailable if status.checking => {
            ("Checking for updates…", String::new(), "lb_download")
        }
        State::NotAvailable if status.not_installed => {
            ("Updates unavailable", note(), "circle_info")
        }
        State::NotAvailable if view.is_error => {
            ("Unable to check for updates", note(), "circle_x_small")
        }
        State::NotAvailable => match status.last_checked {
            Some(t) => ("Up to date", checked_at(t), "circle_check"),
            None => ("Software updates", String::new(), "circle_info"),
        },
    }
}

fn control(title: &str, note: &str, icon: &str, tint: &str, action: AnyElement) -> gpui::Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .py(px(19.))
        .border_b_1()
        .border_color(color("--border-subtle"))
        .child(
            div()
                .flex_1()
                .min_w(px(175.))
                .flex()
                .items_center()
                .gap(px(13.))
                .child(mask_icon(icon, 21., tint))
                .child(
                    div()
                        .min_w(px(0.))
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .child(label(title.to_owned()).font_weight(FontWeight(600.)))
                        .when(!note.is_empty(), |v| v.child(subtle(note.to_owned()))),
                ),
        )
        .child(action)
}

// Notes are untrusted plain text. Use only local icons, and keep unmatched
// changes readable even when a new release introduces an unfamiliar topic.
fn change(text: String) -> gpui::Div {
    let lower = text.to_lowercase();
    let (icon, title, tint) = if lower.contains("dock icon") || lower.contains("dock badge") {
        ("bell", "Dock badges", 0xf46b7a)
    } else if lower.contains("youtube") {
        ("clips_play", "YouTube in chat", 0x849bff)
    } else if lower.contains("whiteboard") {
        ("clips_image", "Whiteboards", 0x37be99)
    } else if lower.contains("attachment") {
        ("attach", "Attachments", 0xb58af8)
    } else if lower.contains("command-v") || lower.contains("keyboard") {
        ("clips_keyboard", "Keyboard and text input", 0x60a4ed)
    } else if lower.contains("window menu") {
        ("settings_system", "Window menu", 0xab95f5)
    } else {
        ("circle_info", "", 0x8a94ed)
    };
    div()
        .flex()
        .items_start()
        .gap(px(12.))
        .child(
            div()
                .flex_none()
                .size(px(32.))
                .rounded(px(9.))
                .bg(rgba(tint << 8 | 0x22))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    svg()
                        .path(format!("icons/{icon}.svg"))
                        .size(px(18.))
                        .text_color(rgb(tint)),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .flex()
                .flex_col()
                .gap(px(3.))
                .when(!title.is_empty(), |v| {
                    v.child(
                        label(title)
                            .text_size(px(14.))
                            .font_weight(FontWeight(600.)),
                    )
                })
                .child(
                    subtle(text).when(title.is_empty(), |v| v.text_color(color("--text-default"))),
                ),
        )
}

impl Root {
    pub(super) fn update_sections(
        &self,
        memory_row: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let state = updater::state();
        let info = updater::status();
        let current = updater::current_version();
        let busy = crate::ui::mac_update_in_progress();
        let mut view = updater_view_for(&state, &info, UpdatePlatform::current());
        let (title, note, icon) = if busy {
            view.enabled = false;
            view.button_label = "Updating…".into();
            ("Preparing update…", String::new(), "lb_download")
        } else {
            status(&state, &info, &view)
        };
        let tint = if view.is_error {
            "--text-feedback-critical"
        } else if icon == "circle_check" {
            "--green-360"
        } else {
            "--text-subtle"
        };
        let description = match updater::channel() {
            Channel::Stable => "Stable releases for everyday use.",
            Channel::Nightly => "Get changes early, with a higher risk of bugs.",
        };
        let update = control(title, &note, icon, tint, self.updater_button(&view, cx));
        let channels = control(
            "Update channel",
            description,
            "clips_settings",
            "--text-subtle",
            self.channel_control(cx),
        );
        let mut block = div()
            .flex()
            .flex_col()
            .child(ribbon(&current))
            .child(update)
            .child(channels)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(10.))
                    .items_center()
                    .justify_between()
                    .pt(px(23.))
                    .child(
                        label(format!("What’s new in {current}"))
                            .font_weight(FontWeight(600.))
                            .text_size(px(18.)),
                    )
                    .child(self.all_releases(cx)),
            );

        // Never present the pending update's release notes as the installed version.
        if let Some((_, items)) = updater::notes::notes_for_display(
            &current,
            &State::NotAvailable,
            info.release_notes.as_ref(),
        ) {
            let key = current.to_string();
            let expanded = self.settings_extra.expanded_release.as_ref() == Some(&key);
            let count = items.len();
            let limit = if expanded { count } else { SHOWN };
            block = block.child(
                div()
                    .flex()
                    .flex_col()
                    .pt(px(21.))
                    .gap(px(18.))
                    .children(items.into_iter().take(limit).map(change)),
            );
            if count > SHOWN {
                let more = if expanded {
                    "Show fewer changes".into()
                } else {
                    format!(
                        "Show {} more {}",
                        count - SHOWN,
                        if count == SHOWN + 1 {
                            "change"
                        } else {
                            "changes"
                        }
                    )
                };
                block = block.child(
                    self.settings_stop(
                        div()
                            .id("mac-release-more")
                            .mt(px(16.))
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .cursor_pointer()
                            .text_size(px(13.))
                            .text_color(color("--text-subtle"))
                            .hover(|v| v.text_color(color("--text-strong"))),
                        "mac-release-more",
                        4.,
                        cx,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.settings_extra.expanded_release = (!expanded).then(|| key.clone());
                        cx.notify();
                    }))
                    .child(more)
                    .child(
                        mask_icon("chevron_down", 15., "--text-subtle").when(expanded, |icon| {
                            icon.with_transformation(gpui::Transformation::rotate(
                                gpui::percentage(0.5),
                            ))
                        }),
                    ),
                );
            }
        } else {
            block =
                block.child(subtle("Release notes aren’t available for this build.").mt(px(12.)));
        }
        let mut sections = vec![block.into_any_element()];
        if let Some(row) = memory_row {
            sections.extend([divider(), row]);
        }
        sections
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "capture")]
    #[gpui::test]
    fn memory_divider_only_appears_with_a_reading(cx: &mut gpui::TestAppContext) {
        let (requests, _queue) = crate::net::request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let (root, cx) = cx.add_window_view(|_, cx| Root::new(requests, updates, cx));
        cx.update(|window, cx| {
            root.update(cx, |root, cx| {
                // Ribbon, status ring setting and support rows have two dividers.
                root.settings_extra.memory.bytes = None;
                assert_eq!(root.gravecord_page(696., window, cx).len(), 5);
                root.settings_extra.memory.bytes = Some(214 << 20);
                assert_eq!(root.gravecord_page(696., window, cx).len(), 7);
            });
        });
    }

    #[test]
    fn ready_still_offers_manual_restart_when_a_newer_check_fails() {
        let state = State::Ready {
            version: "0.7.1".into(),
        };
        let info = updater::Status {
            error: Some("Offline".into()),
            ..Default::default()
        };
        let view = updater_view_for(&state, &info, UpdatePlatform::MacOs);
        assert!(view.enabled);
        assert_eq!(view.action, UpdaterAction::Restart);
        assert_eq!(status(&state, &info, &view).0, "Update ready");
        assert!(status(&state, &info, &view).1.contains("0.7.1"));
        let info = updater::Status::default();
        let view = updater_view_for(&state, &info, UpdatePlatform::MacOs);
        assert_eq!(
            status(&state, &info, &view).1,
            "Restart to install version 0.7.1."
        );
    }

    #[test]
    fn idle_checking_and_unavailable_are_not_up_to_date() {
        let mut info = updater::Status::default();
        let title = |info: &updater::Status| {
            let view = updater_view_for(&State::NotAvailable, info, UpdatePlatform::MacOs);
            status(&State::NotAvailable, info, &view).0
        };
        assert_eq!(title(&info), "Software updates");
        info.last_checked = Some(1);
        assert_eq!(title(&info), "Up to date");
        info.checking = true;
        assert_eq!(title(&info), "Checking for updates…");
        info.checking = false;
        info.error = Some("Offline".into());
        assert_eq!(title(&info), "Unable to check for updates");
        info.not_installed = true;
        assert_eq!(title(&info), "Updates unavailable");
    }

    #[test]
    fn ribbon_contains_gradients_and_apple_asset_renders() {
        for svg in [
            include_bytes!("../../../../assets/branding/gravecord/ui/mac_ribbon.svg").as_slice(),
            include_bytes!("../../../../assets/icons/apple.svg").as_slice(),
        ] {
            let tree = resvg::usvg::Tree::from_data(svg, &Default::default()).unwrap();
            let mut pixmap = resvg::tiny_skia::Pixmap::new(710, 158).unwrap();
            resvg::render(
                &tree,
                resvg::tiny_skia::Transform::identity(),
                &mut pixmap.as_mut(),
            );
            assert!(pixmap.pixels().iter().any(|p| p.alpha() != 0));
        }
    }
}
