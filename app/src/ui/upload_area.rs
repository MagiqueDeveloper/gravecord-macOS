//! The drop area shown while files are dragged over the window (module 738876 around the UploadArea of module 65593):
//! the window darkened to `--opacity-black-80`, a 310 by 170 brand card with a dashed inner frame, the document, image
//! and code art fanned out above "Upload to **#channel**" (or "Insta Upload Mode!" while Shift is held, or "Upload to
//! post" / "Upload to thread" for FirstThreadMessage drafts), sparkle accents (`u` of 65593), center art drop shadow,
//! and "You can add comments before uploading. / Hold shift to upload directly.". A drop with Shift held sends the
//! files at once, as `requireConfirm: false` does (module 518960); otherwise they wait in the composer.

use super::thread_side::SideKind;
use super::{Root, color};
use gpui::{
    AnyElement, App, BoxShadow, Context, DragMoveEvent, ExternalPaths, FontWeight, Image,
    ImageFormat, IntoElement, MouseMoveEvent, ParentElement, PlatformInput, Styled, Window, div,
    hsla, img, point, prelude::*, px,
};
use std::sync::Arc;

/// The place of the thread panel in the window, noted as it is drawn.
pub(super) const THREAD_SIDE: &str = "thread-side-panel";
/// The place of SidebarChat's panel.
pub(super) const SIDEBAR_SIDE: &str = "sidebar-chat-panel";

/// The art (`$8` of module 698638, `ir = [1, 0, 2]`) in paint order (`wrapOne`, `wrapThree`, `wrapTwo`): the asset,
/// its turn in degrees and the centre of its 100 by 130 box from the top left of the 100 by 60 `.icons` box (the
/// wrap's lift of 70 or 80px plus the art's final `translate3d`).
const ART: [(&str, f32, (f32, f32)); 3] = [
    ("9ebe3ef63aafee84", -30., (6., -11.)),
    ("f4bad77442422ded", 30., (94., -11.)),
    ("5dea307a4037ec4e", 0., (50., -21.)),
];

/// Seven sparkle accents (`u` of module 65593, CSS 138267) around the fanned upload art: `(x, y, size, opacity)`.
const SPARKLES: [(f32, f32, f32, f32); 7] = [
    (-44., -54., 6., 0.85),
    (138., -48., 7., 0.85),
    (-62., -12., 4., 0.65),
    (156., -8., 5., 0.7),
    (18., -76., 5., 0.75),
    (86., -74., 4., 0.65),
    (128., -78., 6., 0.8),
];

/// Draft target mode for module 738876 title and description selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum UploadTitleKind {
    Normal,
    FirstThreadPost,
    FirstThread,
}

/// A canvas around each turned 72 by 96 drawing large enough for its turned bounds (151.6 by 162.6 in the capture).
const CANVAS: (f32, f32) = (160., 170.);

fn art_key(asset: &str) -> String {
    format!("text:upload-area-{asset}")
}

/// The title (`dYP2Fc`, `RBBLhL`, `gUx4eu`, `h76ulG`) and description (`lpgkzq`, `usQh4J`) of module 738876.
pub(super) fn title_for_kind(
    kind: UploadTitleKind,
    destination: &str,
    shift: bool,
) -> (String, Option<String>, &'static str) {
    match kind {
        UploadTitleKind::FirstThreadPost => (dc_intl::t("RBBLhL").to_owned(), None, "lpgkzq"),
        UploadTitleKind::FirstThread => (dc_intl::t("gUx4eu").to_owned(), None, "lpgkzq"),
        UploadTitleKind::Normal if shift => (dc_intl::t("h76ulG").to_owned(), None, "usQh4J"),
        UploadTitleKind::Normal => {
            // `dYP2Fc`: `"Upload to **{destination}**"` (extracts prefix before bold destination hook).
            let runs = dc_intl::format_runs("dYP2Fc", &[("destination", destination.into())]);
            let mut prefix = String::new();
            let mut bold_dest: Option<String> = None;
            for (text, hook) in runs {
                if hook.as_deref() == Some("$b") {
                    bold_dest = Some(text);
                } else if bold_dest.is_none() {
                    prefix.push_str(&text);
                }
            }
            (
                prefix,
                bold_dest.or_else(|| Some(destination.to_owned())),
                "usQh4J",
            )
        }
    }
}

/// The title: `dYP2Fc` with the channel as module 47167 `m1(channel, ..., true)` names it, or `h76ulG` with Shift.
#[cfg(test)]
pub(super) fn title(destination: &str, shift: bool) -> (String, Option<String>) {
    let (prefix, dest, _) = title_for_kind(UploadTitleKind::Normal, destination, shift);
    (prefix, dest)
}

/// Files dragged in right after a key press. The window counts the keyboard as the last input until the pointer moves,
/// and a drag of files is no such move, so nothing under it would light up or take the drop: one move at the same place
/// makes up for it.
pub(super) fn wake_pointer_for_files(
    drag: &DragMoveEvent<ExternalPaths>,
    window: &mut Window,
    cx: &mut App,
) {
    if !window.last_input_was_keyboard() {
        return;
    }
    // An event carries the position before the zoom of the interface.
    let zoom = window.ui_zoom();
    let at = drag.event.position;
    let moved = MouseMoveEvent {
        position: point(at.x * zoom, at.y * zoom),
        ..drag.event.clone()
    };
    window.defer(cx, move |window, cx| {
        window.dispatch_event(PlatformInput::MouseMove(moved), cx);
    });
}

impl Root {
    /// The channel as the title names it: `#name` for a server channel, `"name"` for a thread, a voice channel's
    /// bare name, `@name` for a DM and a group's name.
    fn upload_destination(&self) -> String {
        let title = self.channel_title();
        if self.current_thread().is_some() {
            return format!("\"{title}\"");
        }
        if let Some(channel) = self.current_channel() {
            return match channel.kind {
                dc_state::ChannelKind::Text | dc_state::ChannelKind::Other(5 | 15 | 16 | 21) => {
                    format!("#{title}")
                }
                _ => title,
            };
        }
        match self.current_dm() {
            Some(dm) if dm.kind == 3 => title,
            Some(_) => format!("@{title}"),
            None => title,
        }
    }

    /// `I` and `R` of module 738876: no layer (settings) is open, no active slash command is open,
    /// the channel is not behind an unaccepted NSFW/age gate (`F` of 323073), and the channel is a DM
    /// or a server channel the account may attach files in.
    pub(super) fn upload_area_allowed(&self) -> bool {
        if self.settings.is_some()
            || self.server_settings.is_some()
            || self.channel_settings.is_some()
            || self.profile_editor.is_some()
            || self.slash.pending.is_some()
            || self.spoiler_gating_channel().is_some()
        {
            return false;
        }
        let Some(channel) = self.channel else {
            return false;
        };
        if !self.stores.can_send_messages_to(channel) {
            return false;
        }
        let Some(guild) = self.guild else {
            return self
                .stores
                .private_channels
                .iter()
                .any(|known| known.id == channel);
        };
        // The page of a forum takes files for a new post, so it needs the right to write one.
        if let Some(forum) = self.current_channel().filter(|known| known.is_forum())
            && !self.can_write_post(forum)
        {
            return false;
        }
        let place = self.current_channel().cloned().or_else(|| {
            let parent = self.current_thread()?.parent_id;
            self.stores
                .guild(guild)?
                .channels
                .iter()
                .find(|known| known.id == parent)
                .cloned()
        });
        place.is_some_and(|place| {
            self.my_permission(guild, Some(&place), dc_state::permissions::ATTACH_FILES)
        })
    }

    fn upload_title_kind(&self, window: &Window) -> UploadTitleKind {
        if self.view().is_some() {
            UploadTitleKind::Normal
        } else if self
            .post_drop_target(f32::from(window.mouse_position().x))
            .is_some()
        {
            UploadTitleKind::FirstThreadPost
        } else if self.new_thread.is_some() {
            if self
                .current_channel()
                .is_some_and(|ch| matches!(ch.kind, dc_state::ChannelKind::Other(15 | 16)))
            {
                UploadTitleKind::FirstThreadPost
            } else {
                UploadTitleKind::FirstThread
            }
        } else {
            UploadTitleKind::Normal
        }
    }

    /// Asks for the three drawings the first time a drag is seen.
    pub(super) fn upload_area_frame(&mut self, cx: &Context<Self>) {
        if !cx.has_active_drag() || self.texts.contains_key(&art_key(ART[0].0)) {
            return;
        }
        for (asset, _, _) in ART {
            self.request_image(
                art_key(asset),
                format!("https://discordapp.com/assets/{asset}.svg"),
            );
        }
    }

    /// The turned drawing, made once: the same image every frame, so it is rasterised once.
    fn upload_art(&self, asset: &'static str, degrees: f32) -> Option<Arc<Image>> {
        thread_local! {
            static ART_CACHE: std::cell::RefCell<std::collections::HashMap<&'static str, Arc<Image>>> =
                Default::default();
        }
        if let Some(image) = ART_CACHE.with(|cache| cache.borrow().get(asset).cloned()) {
            return Some(image);
        }
        let source = self.texts.get(&art_key(asset))?;
        let svg = super::quickswitcher::rotated_svg(source, degrees, false, CANVAS.0, CANVAS.1)?;
        let image = Arc::new(Image::from_bytes(ImageFormat::Svg, svg.into_bytes()));
        ART_CACHE.with(|cache| cache.borrow_mut().insert(asset, image.clone()));
        Some(image)
    }

    /// The area over the whole window while an external drag is in progress; it shows once the drag is over it
    /// (`uploadModalIn`: opacity 1).
    pub(super) fn file_drop_area(&self, window: &Window, cx: &Context<Self>) -> Option<AnyElement> {
        if !cx.has_active_drag()
            || !self.upload_area_allowed()
            || (self.view().is_none() && self.over_side_panel(window))
        {
            return None;
        }
        let (text, destination, desc_key) = title_for_kind(
            self.upload_title_kind(window),
            &self.upload_destination(),
            window.modifiers().shift,
        );
        let icons = div()
            .relative()
            .w(px(100.))
            .h(px(60.))
            .flex_none()
            // `u` of module 65593 (CSS 138267): sparkle accents framing the fanned document art.
            .children(SPARKLES.iter().map(|&(sx, sy, size, alpha)| {
                div()
                    .absolute()
                    .left(px(sx))
                    .top(px(sy))
                    .size(px(size))
                    .rounded_full()
                    .bg(hsla(0., 0., 1., alpha))
            }))
            .children(
                ART.iter()
                    .enumerate()
                    .filter_map(|(idx, (asset, degrees, (x, y)))| {
                        let image = self.upload_art(asset, *degrees)?;
                        let mut el = div()
                            .absolute()
                            .left(px(x - CANVAS.0 / 2.))
                            .top(px(y - CANVAS.1 / 2.))
                            .w(px(CANVAS.0))
                            .h(px(CANVAS.1))
                            .child(img(image).w(px(CANVAS.0)).h(px(CANVAS.1)));
                        // Center art (`wrapTwo`) carries a soft drop shadow in CSS 138267.
                        if idx == 2 {
                            el = el.shadow(vec![BoxShadow {
                                color: hsla(0., 0., 0., 0.28),
                                offset: point(px(0.), px(6.)),
                                blur_radius: px(16.),
                                spread_radius: px(-8.),
                                inset: false,
                            }]);
                        }
                        Some(el)
                    }),
            );
        let card = div()
            .relative()
            .w(px(310.))
            .h(px(170.))
            .flex_none()
            .flex()
            // `.bgScale`: the brand card, 10px past the frame on each side in the capture, radius 10.
            .child(
                div()
                    .absolute()
                    .left(px(-10.))
                    .top(px(-10.))
                    .w(px(330.))
                    .h(px(190.))
                    .rounded(px(10.))
                    .bg(color("--brand-500")),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    // `.inner`: `width: 100%`, so a long destination wraps instead of widening the frame.
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .border_2()
                    .border_dashed()
                    .border_color(color("--opacity-white-40"))
                    .rounded(px(6.))
                    .text_color(color("--white"))
                    .child(icons)
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .px(px(8.))
                            .text_center()
                            .text_size(px(22.))
                            .line_height(px(22.))
                            .font_weight(FontWeight(700.))
                            .child(format!("{text}{}", destination.unwrap_or_default())),
                    )
                    .child(
                        div()
                            .mt(px(4.))
                            .w_full()
                            .min_w_0()
                            .px(px(8.))
                            .text_center()
                            .flex()
                            .flex_col()
                            .items_center()
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .children(
                                dc_intl::t(desc_key)
                                    .split('\n')
                                    .map(|line| div().child(line.to_owned())),
                            ),
                    ),
            );
        Some(
            div()
                .id("upload-area")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(color("--opacity-black-80"))
                .opacity(0.)
                .drag_over::<gpui::ExternalPaths>(|style, _, _, _| style.opacity(1.))
                .child(card)
                .into_any_element(),
        )
    }

    /// Whether the pointer is over a panel beside the chat, which has a drop area of its own (module 289287 mounts one
    /// with the thread as its channel, as each chat does).
    fn over_side_panel(&self, window: &Window) -> bool {
        let anchors = self.tip_anchors.borrow();
        [
            (THREAD_SIDE, self.thread_side.is_some()),
            (SIDEBAR_SIDE, self.sidebar_chat_shown()),
        ]
        .into_iter()
        .any(|(panel, open)| {
            open && anchors
                .get(panel)
                .is_some_and(|panel| panel.contains(&window.mouse_position()))
        })
    }

    /// The drop area of the view of `kind`, over the view alone, while files are dragged.
    pub(super) fn side_drop_area(
        &mut self,
        kind: SideKind,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !cx.has_active_drag() {
            return None;
        }
        self.in_view(Some(kind), |this| this.file_drop_area(window, cx))?
    }

    /// A drop on the view of `kind`.
    pub(super) fn drop_files_on_view(
        &mut self,
        kind: SideKind,
        paths: &ExternalPaths,
        shift: bool,
        cx: &mut Context<Self>,
    ) {
        self.in_view(Some(kind), |this| this.drop_files(paths, shift, cx));
    }

    /// `preventUnwantedDrop` of module 65593: a drop holding anything but files (a folder) is refused with "Invalid
    /// file type" unless AutoZipper is active to pack folders and targeted extensions.
    pub(super) fn refuse_dropped_folder(
        &mut self,
        paths: &[std::path::PathBuf],
        cx: &mut Context<Self>,
    ) -> bool {
        if all_files(paths) || super::plugin_hooks::auto_zipper::can_accept_drop(paths) {
            return false;
        }
        self.upload_error = Some(super::upload_error::UploadError::Plain {
            title: dc_intl::t("azO1Pe"),
            help: dc_intl::t("Koklr/").to_owned(),
        });
        cx.notify();
        true
    }

    /// A drop over the area: with Shift the files go out at once with no text (`sendMessage` with
    /// `attachmentsToUpload`, location INSTANT_UPLOAD); otherwise they join the composer.
    pub(super) fn drop_files(
        &mut self,
        paths: &gpui::ExternalPaths,
        shift: bool,
        cx: &mut Context<Self>,
    ) {
        // A read-only composer takes no files, and a Shift drop sends nothing.
        if self.new_thread.is_none() && self.composer_disabled() {
            return;
        }
        let raw_paths = paths.paths();
        if self.refuse_dropped_folder(raw_paths, cx) {
            return;
        }
        // The window has no upload area while a command is open: only the cards of its file options take a drop.
        if self.command_takes_files() {
            return;
        }
        let instant = shift && self.upload_area_allowed();
        let Some(channel) = self.channel.filter(|_| instant) else {
            self.on_drop_files(paths, cx);
            return;
        };
        let paths = super::plugin_hooks::auto_zipper::prepare_paths(raw_paths.to_vec());
        let sizes = super::uploads::file_sizes(&paths);
        self.sync_channel_attachments();
        if self.refuse_upload(&sizes) {
            cx.notify();
            return;
        }
        let files: Vec<_> = paths
            .into_iter()
            .filter_map(super::uploads::Pending::new)
            .map(|pending| pending.upload())
            .collect();
        if !files.is_empty() {
            self.start_local_send(channel, String::new(), files, None, Vec::new());
        }
        cx.notify();
    }
}

/// `isAllDropFiles` of module 65593: every dropped entry is a file (a folder, or a path that is gone, is not).
fn all_files(paths: &[std::path::PathBuf]) -> bool {
    paths
        .iter()
        .all(|path| std::fs::metadata(path).is_ok_and(|meta| meta.is_file()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_in_the_drop_is_an_invalid_file_type() {
        let folder = std::env::temp_dir();
        let file = folder.join("gravecord-upload-area-test.txt");
        std::fs::write(&file, b"x").unwrap();
        assert!(all_files(std::slice::from_ref(&file)));
        assert!(!all_files(&[file.clone(), folder]));
        let _ = std::fs::remove_file(file);
        assert_eq!(dc_intl::t("azO1Pe"), "Invalid file type");
    }

    #[test]
    fn shift_turns_the_title_into_insta_upload_mode() {
        assert_eq!(
            title("#general", false),
            ("Upload to ".to_owned(), Some("#general".to_owned()))
        );
        assert_eq!(
            title("#general", true),
            ("Insta Upload Mode!".to_owned(), None)
        );
    }
}

#[cfg(all(test, feature = "capture"))]
mod window_tests {
    use super::*;
    use gpui::{FileDropEvent, Render, TestAppContext};

    #[derive(Default)]
    struct Page(usize);

    impl Render for Page {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .on_drag_move(wake_pointer_for_files)
                .on_drop(cx.listener(|this, _: &ExternalPaths, _, _| this.0 += 1))
        }
    }

    #[test]
    fn files_dropped_right_after_a_key_press_are_taken() {
        let mut app = TestAppContext::single();
        let (page, cx) = app.add_window_view(|_, _| Page::default());
        for zoom in [1., 1.5] {
            cx.update(|window, cx| window.set_ui_zoom(zoom, cx));
            cx.run_until_parked();
            cx.simulate_keystrokes("a");
            let position = point(px(50.), px(50.));
            let paths = ExternalPaths([std::path::PathBuf::from("cat.png")].into_iter().collect());
            cx.simulate_event(FileDropEvent::Entered { position, paths });
            cx.run_until_parked();
            let at = cx.update(|window, _| window.mouse_position());
            assert_eq!(at, point(px(50. / zoom), px(50. / zoom)));
            cx.simulate_event(FileDropEvent::Submit { position });
            cx.run_until_parked();
        }
        assert_eq!(page.read_with(cx, |page, _| page.0), 2);
        app.update(|cx| cx.quit());
        app.run_until_parked();
    }
}
