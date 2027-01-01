//! Files waiting to be sent: the composer's upload area (`channelAttachmentArea_iH8bsl`, cards `upload_JyxBSo`,
//! action bar `wrapper_Z0MHyc`) and file kinds (`I` in module 453771). Sizes from
//! `design/dom/channel/attaching-darker-cozy.json`.

use super::{Root, color, icon};
use dc_proto::pin;
use gpui::{
    AnyElement, Bounds, BoxShadow, Context, DispatchPhase, ExternalPaths, FontWeight,
    HighlightStyle, HitboxBehavior, Image, ImageFormat, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PathPromptOptions, ScrollHandle, SharedString, StyledText,
    TouchRegion, canvas, div, fill, hsla, img, point, prelude::*, px, rgb, size,
};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

/// `h` in module 453771, in order: the first rule that matches decides. Type rules test the MIME type, name rules
/// the lower-cased file name.
pub(super) fn file_kind(name: &str, mime: Option<&str>) -> &'static str {
    let name = name.to_lowercase();
    let ends = |extensions: &[&str]| {
        extensions
            .iter()
            .any(|extension| name.ends_with(&format!(".{extension}")))
    };
    if let Some(mime) = mime {
        if mime.starts_with("image/vnd.adobe.photoshop") {
            return "photoshop";
        }
        if mime.starts_with("image/svg+xml") {
            return "webcode";
        }
        if mime.starts_with("image/") {
            return "image";
        }
        if mime.starts_with("video/") {
            return "video";
        }
    }
    if name.is_empty() {
        return "unknown";
    }
    if ends(&["pdf"]) {
        "acrobat"
    } else if name.contains(".ae") {
        "ae"
    } else if ends(&["sketch"]) {
        "sketch"
    } else if ends(&["ai"]) {
        "ai"
    } else if ends(&["rar", "zip", "7z", "tar", "tar.gz"]) {
        "archive"
    } else if ends(&[
        "c++",
        "cpp",
        "cc",
        "c",
        "h",
        "hpp",
        "mm",
        "m",
        "json",
        "js",
        "ts",
        "rb",
        "rake",
        "py",
        "asm",
        "fs",
        "pyc",
        "dtd",
        "cgi",
        "bat",
        "rss",
        "java",
        "graphml",
        "idb",
        "lua",
        "o",
        "gml",
        "prl",
        "sls",
        "conf",
        "cmake",
        "make",
        "sln",
        "vbe",
        "cxx",
        "wbf",
        "vbs",
        "r",
        "wml",
        "php",
        "bash",
        "applescript",
        "fcgi",
        "yaml",
        "ex",
        "exs",
        "sh",
        "ml",
        "actionscript",
    ]) {
        "code"
    } else if ends(&[
        "txt", "rtf", "doc", "docx", "md", "pages", "ppt", "pptx", "pptm", "key", "log",
    ]) {
        "document"
    } else if ends(&["xls", "xlsx", "numbers", "csv"]) {
        "spreadsheet"
    } else if ends(&["html", "xhtml", "htm", "xml", "xsd", "css", "styl"]) {
        "webcode"
    } else if ends(&["mp3", "ogg", "opus", "wav", "aiff", "flac"]) {
        "audio"
    } else {
        "unknown"
    }
}

/// The `icon_sBdlOA` background of each kind, served from the web app's assets.
pub(super) fn kind_icon(kind: &str) -> &'static str {
    match kind {
        "video" => "98178bd2173d947a.svg",
        "acrobat" => "a42338c030af6d9c.svg",
        "ae" => "88b289225ff6142a.svg",
        "sketch" => "c9f0992f0ab98d49.svg",
        "ai" => "93636da24d7ab467.svg",
        "archive" => "f89b66e97ea52ba7.svg",
        "code" => "f4bad77442422ded.svg",
        "document" => "9ebe3ef63aafee84.svg",
        "photoshop" | "ps" => "1084490cf680dd7c.svg",
        "spreadsheet" => "b8ca4488a6d443bc.svg",
        "webcode" => "6e688b0c124e0ca8.svg",
        "audio" => "a6db1d05d35f13d0.svg",
        _ => "94660b205108a49f.svg",
    }
}

pub(super) fn kind_icon_key(kind: &str) -> String {
    format!("filekind:{kind}")
}

pub(super) fn kind_icon_url(kind: &str) -> String {
    format!("{}/assets/{}", pin::WEBAPP_ORIGIN, kind_icon(kind))
}

/// Whether the file is a picture by its type (`type.startsWith("image/")`).
pub(super) fn is_picture(path: &std::path::Path) -> bool {
    mime_of(path).is_some_and(|mime| mime.starts_with("image/"))
}

fn mime_of(path: &std::path::Path) -> Option<&'static str> {
    let extension = path.extension()?.to_str()?.to_lowercase();
    Some(match extension.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        "psd" => "image/vnd.adobe.photoshop",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        _ => return None,
    })
}

type Cover = Arc<OnceLock<Option<Arc<Image>>>>;

/// A card that is there before all of its picture is ([`Root::spawn_previews`]).
pub(super) struct Unfinished {
    path: PathBuf,
    /// The picture and where its cover goes. `None` for a video, which has no picture yet.
    picture: Option<(Arc<Image>, Cover)>,
}

pub(crate) struct Pending {
    pub path: PathBuf,
    pub name: String,
    pub(crate) kind: &'static str,
    pub(super) preview: Option<Arc<Image>>,
    /// The picture's own size, for fitting it into the card.
    pub(super) picture: Option<(u32, u32)>,
    /// The picture as a card shows it under the spoiler mark: blurred, over the spoiler background. Made off the UI
    /// thread once the card is there, or when it is first asked for.
    blurred: Cover,
    /// The alt text set in Modify Attachment.
    pub description: Option<String>,
    /// Not in the pinned client: the card's AnonymiseFileNames switch, `None` until pressed (`plugin_hooks.rs`).
    pub anonymise: Option<bool>,
    /// The thumbnail of a media channel's new post (`isThumbnail` of module 745431 `lW`).
    pub(super) thumbnail: bool,
}

/// The accessible name of an upload card's picture (module 914905): `8TRAzR` with the alt text, else `lXoOEZ`; a
/// file without a name is "uploaded image" (`lduvqL`).
pub(super) fn media_label(name: &str, alt: Option<&str>) -> String {
    let file = if name.is_empty() {
        dc_intl::t("lduvqL").to_owned()
    } else {
        name.to_owned()
    };
    match alt.filter(|alt| !alt.is_empty()) {
        Some(alt) => dc_intl::t!("8TRAzR", filename = file, alt = alt).to_string(),
        None => dc_intl::t!("lXoOEZ", filename = file).to_string(),
    }
}

/// The prefix that marks an attachment as a spoiler (`SPOILER_` in module 453771).
pub(super) const SPOILER_PREFIX: &str = "SPOILER_";

/// The name with the spoiler mark switched: added when absent, taken off when present.
pub(super) fn toggle_spoiler(name: &str) -> String {
    match name.strip_prefix(SPOILER_PREFIX) {
        Some(plain) => plain.to_owned(),
        None => format!("{SPOILER_PREFIX}{name}"),
    }
}

impl Pending {
    pub(super) fn from_upload(upload: crate::net::Upload) -> Option<Self> {
        let mut pending = Self::new(upload.path)?;
        pending.name = upload.name;
        pending.description = upload.description;
        Some(pending)
    }

    pub(super) fn new(path: PathBuf) -> Option<Self> {
        let name = path.file_name()?.to_string_lossy().into_owned();
        let mime = mime_of(&path);
        let kind = file_kind(&name, mime);
        let (preview, picture) = if kind == "image" {
            let bytes = std::fs::read(&path).ok()?;
            let size = image::ImageReader::new(std::io::Cursor::new(&bytes))
                .with_guessed_format()
                .ok()
                .and_then(|reader| reader.into_dimensions().ok());
            let format = match mime {
                Some("image/jpeg") => ImageFormat::Jpeg,
                Some("image/gif") => ImageFormat::Gif,
                Some("image/webp") => ImageFormat::Webp,
                Some("image/bmp") => ImageFormat::Bmp,
                _ => ImageFormat::Png,
            };
            (Some(Arc::new(Image::from_bytes(format, bytes))), size)
        } else {
            (None, None)
        };
        Some(Self {
            path,
            name,
            kind,
            preview,
            picture,
            blurred: Cover::default(),
            description: None,
            anonymise: None,
            thumbnail: false,
        })
    }

    /// What hides the picture under the spoiler mark. `None` without that mark, or without a picture that can be read.
    fn cover(&self) -> Option<Arc<Image>> {
        let preview = self.preview.as_ref().filter(|_| self.is_spoiler())?;
        self.blurred.get_or_init(|| spoiler_cover(preview)).clone()
    }

    /// The picture as a small card or tile shows it (blurred under the spoiler mark) and its own size.
    pub(super) fn tile_picture(&self) -> Option<(Arc<Image>, (u32, u32))> {
        let cover = self.cover();
        Some((cover.or_else(|| self.preview.clone())?, self.picture?))
    }

    /// The picture and the size it is drawn at in Modify Attachment: its own size, at most 150 tall and the 430px
    /// column less 2 x 16 wide (`imageFilePreviewImg_TLgD1o`).
    pub(super) fn preview_image(&self) -> Option<(Arc<Image>, f32, f32)> {
        let (width, height) = (self.picture?.0 as f32, self.picture?.1 as f32);
        let scale = (398. / width).min(150. / height).min(1.);
        Some((self.preview.clone()?, width * scale, height * scale))
    }

    /// Not in the pinned client: the card as PreviewMessage's preview shows it (`plugin_hooks/preview_message.rs`).
    pub(in crate::ui) fn preview_file(&self) -> super::plugin_hooks::PreviewFile {
        super::plugin_hooks::PreviewFile {
            name: self.name.clone(),
            size: std::fs::metadata(&self.path).map_or(0, |meta| meta.len()),
            content_type: mime_of(&self.path),
            picture: self.picture,
        }
    }

    /// Not in the pinned client: the card's picture for PreviewMessage's preview.
    pub(in crate::ui) fn preview_picture(&self) -> Option<Arc<Image>> {
        self.preview.clone()
    }

    pub fn is_spoiler(&self) -> bool {
        self.name.starts_with(SPOILER_PREFIX)
    }

    /// What the message sends for this card.
    pub fn upload(self) -> crate::net::Upload {
        self.to_upload()
    }

    /// As [`Self::upload`], for a form that keeps its cards until the request is answered.
    pub(super) fn to_upload(&self) -> crate::net::Upload {
        // Not in the pinned client: AnonymiseFileNames renames the file as it is sent (`plugin_hooks.rs`);
        // FixFileExtensions remaps extensions when AnonymiseFileNames is off.
        let name = super::plugin_hooks::anonymised_name(&self.name, self.anonymise)
            .unwrap_or_else(|| super::plugin_hooks::fix_file_extension(&self.name));
        crate::net::Upload {
            path: self.path.clone(),
            name,
            description: self.description.clone(),
            is_clip: false,
            clip: None,
        }
    }
}

/// [`spoiler_bake`] of a file.
fn spoiler_cover(picture: &Image) -> Option<Arc<Image>> {
    spoiler_bake(crate::pictures::load(picture.bytes())?)
}

/// The spoiler cover of a picture: the picture fitted to the card's media box, blurred with a 28px radius and laid at
/// 28% over `--__spoiler-background-color--hidden` (oklab 0.516 0.0027 -0.0139, rgb 102 103 112). The radius and the
/// share are fitted to the pixels of `design/golden/windows/upload/row-image-spoiler` (mean error under 2 levels).
fn spoiler_bake(decoded: image::DynamicImage) -> Option<Arc<Image>> {
    const COVER: [f32; 3] = [102., 103., 112.];
    const SHARE: f32 = 0.28;
    let (width, height) = fitted((decoded.width(), decoded.height()));
    let small = crate::pictures::resize_read(
        decoded,
        width.round().max(1.) as u32,
        height.round().max(1.) as u32,
        dc_media::scale::Filter::Triangle,
    )
    .into_rgba8();
    let mut blurred = image::imageops::blur(&small, 28.);
    for pixel in blurred.pixels_mut() {
        for (channel, cover) in pixel.0.iter_mut().zip(COVER) {
            *channel = (cover * (1. - SHARE) + f32::from(*channel) * SHARE).round() as u8;
        }
        pixel.0[3] = 255;
    }
    let mut png = Vec::new();
    image::DynamicImage::ImageRgba8(blurred)
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .ok()?;
    Some(Arc::new(Image::from_bytes(ImageFormat::Png, png)))
}

/// What follows the last card in the row: the action bar hangs 15px past the card's edge and counts as content
/// (`design/dom/upload/row-three-scroll`: the bar of the last card ends at 1111, the row starts at 384).
const ROW_TAIL: f32 = 15.;

/// The scrollable width of a row of `count` cards (`upload_JyxBSo` 218 wide, 24 apart, 10 in front).
fn row_content_width(count: usize) -> f32 {
    10. + count as f32 * 218. + count.saturating_sub(1) as f32 * 24. + ROW_TAIL
}

/// `scrollbarGhost_s8JExU`: a 14px interactive bar under the row whose track (8% black) and thumb (40% black) keep a
/// 3px margin (module 415695's CSS). Supports clicking anywhere on the track and dragging the thumb directly.
fn upload_scrollbar(handle: ScrollHandle) -> impl IntoElement {
    use std::cell::RefCell;
    thread_local! {
        static DRAG_GRAB: RefCell<Option<f32>> = const { RefCell::new(None) };
    }
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |bounds, hitbox, window, _| {
            let max = f32::from(handle.max_offset().x);
            if max <= 0.5 {
                return;
            }
            let track = Bounds::new(
                point(bounds.left() + px(3.), bounds.top() + px(3.)),
                size((bounds.size.width - px(6.)).max(px(1.)), px(8.)),
            );
            let track_w = f32::from(track.size.width);
            let viewport = f32::from(bounds.size.width);
            let thumb_w = (track_w * (viewport / (viewport + max)))
                .max(40.)
                .min(track_w);
            let travel = (track_w - thumb_w).max(0.);
            let scrolled = (-f32::from(handle.offset().x) / max).clamp(0., 1.);
            let thumb_local = travel * scrolled;
            let current_view = window.current_view();
            window.insert_touch_region(TouchRegion::Drag, hitbox.clone());

            {
                let handle = handle.clone();
                let hitbox = hitbox.clone();
                window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble
                        || event.button != MouseButton::Left
                        || !hitbox.is_hovered(window)
                    {
                        return;
                    }
                    let local_x = f32::from(event.position.x - track.left());
                    let grab = if local_x >= thumb_local && local_x <= thumb_local + thumb_w {
                        local_x - thumb_local
                    } else {
                        let desired = (local_x - thumb_w / 2.).clamp(0., travel);
                        let target = if travel > 0.5 {
                            (desired / travel) * max
                        } else {
                            0.
                        };
                        handle.set_offset(point(px(-target), handle.offset().y));
                        thumb_w / 2.
                    };
                    DRAG_GRAB.with(|slot| *slot.borrow_mut() = Some(grab));
                    cx.stop_propagation();
                    cx.notify(current_view);
                });
            }

            {
                let handle = handle.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    let grab = DRAG_GRAB.with(|slot| *slot.borrow());
                    if let Some(grab) = grab {
                        if event.pressed_button == Some(MouseButton::Left) {
                            let local_x = f32::from(event.position.x - track.left());
                            let desired = (local_x - grab).clamp(0., travel);
                            let target = if travel > 0.5 {
                                (desired / travel) * max
                            } else {
                                0.
                            };
                            handle.set_offset(point(px(-target), handle.offset().y));
                        } else {
                            DRAG_GRAB.with(|slot| *slot.borrow_mut() = None);
                        }
                        cx.stop_propagation();
                        cx.notify(current_view);
                    }
                });
            }

            window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                    let ended = DRAG_GRAB.with(|slot| slot.borrow_mut().take().is_some());
                    if ended {
                        cx.notify(current_view);
                    }
                }
            });

            let dragging = DRAG_GRAB.with(|slot| slot.borrow().is_some());
            let thumb_alpha = if dragging || hitbox.is_hovered(window) {
                0.55
            } else {
                0.4
            };
            window.paint_quad(fill(track, hsla(0., 0., 0., 0.12)).corner_radii(px(4.)));
            window.paint_quad(
                fill(
                    Bounds::new(
                        point(track.left() + px(thumb_local), track.top()),
                        size(px(thumb_w), px(8.)),
                    ),
                    hsla(0., 0., 0., thumb_alpha),
                )
                .corner_radii(px(4.)),
            );
        },
    )
    .cursor_pointer()
    .mr(px(12.))
    .h(px(14.))
}

/// The 200px media box of a card: a picture fitted to its width, centred above the name.
fn fitted(picture: (u32, u32)) -> (f32, f32) {
    let (width, height) = (picture.0 as f32, picture.1 as f32);
    let scale = (200. / width).min(174. / height);
    (width * scale, height * scale)
}

struct VideoPreview {
    preview: Arc<Image>,
    size: (u32, u32),
    blurred: Option<Arc<Image>>,
}

fn decode_video_preview(path: &std::path::Path) -> Option<VideoPreview> {
    const MAX_PREVIEW_FILE_BYTES: u64 = 256 * 1024 * 1024;
    let meta = std::fs::metadata(path).ok()?;
    if meta.len() == 0 || meta.len() > MAX_PREVIEW_FILE_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let rgba = crate::video_clip::mp4_first_frame_rgba(&bytes)?;
    let size = (rgba.width(), rgba.height());
    let (fw, fh) = fitted(size);
    let thumb = crate::pictures::resize(
        &rgba,
        (fw.round().max(1.) as u32).saturating_mul(2),
        (fh.round().max(1.) as u32).saturating_mul(2),
        dc_media::scale::Filter::Triangle,
    );
    let blurred = spoiler_bake(rgba.into());
    let mut png = Vec::new();
    thumb
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .ok()?;
    Some(VideoPreview {
        preview: Arc::new(Image::from_bytes(ImageFormat::Png, png)),
        size,
        blurred,
    })
}

pub(super) fn file_sizes(paths: &[PathBuf]) -> Vec<u64> {
    paths
        .iter()
        .filter_map(|path| std::fs::metadata(path).ok())
        .filter(|meta| meta.is_file())
        .map(|meta| meta.len())
        .collect()
}

impl Root {
    pub(super) fn build_pending_batch(
        &mut self,
        paths: Vec<PathBuf>,
    ) -> (Vec<Pending>, Vec<Unfinished>) {
        let mut built = Vec::new();
        let mut unfinished = Vec::new();
        for path in paths {
            if let Some(pending) = Pending::new(path) {
                // The art of the kind also draws the card of the message that sends this file.
                self.request_image(kind_icon_key(pending.kind), kind_icon_url(pending.kind));
                let picture = pending.preview.clone();
                if pending.kind == "video" || picture.is_some() {
                    unfinished.push(Unfinished {
                        path: pending.path.clone(),
                        picture: picture.map(|picture| (picture, pending.blurred.clone())),
                    });
                }
                built.push(pending);
            }
        }
        (built, unfinished)
    }

    /// Reads the pictures of new cards: a video's first one, and what a picture looks like under the spoiler mark.
    pub(super) fn spawn_previews(
        &self,
        unfinished: Vec<Unfinished>,
        target_channel: Option<dc_state::Id>,
        cx: &mut Context<Self>,
    ) {
        for Unfinished { path, picture } in unfinished {
            cx.spawn(async move |this, cx| {
                let worker_path = path.clone();
                // `None` when the card can stay as it is, `Some(None)` when its picture cannot be read.
                let change = cx
                    .background_executor()
                    .spawn(async move {
                        let Some((picture, cover)) = picture else {
                            return decode_video_preview(&worker_path).map(Some);
                        };
                        let cover = cover.get_or_init(|| spoiler_cover(&picture));
                        cover.is_none().then_some(None)
                    })
                    .await;
                if let Some(decoded) = change {
                    let _ = this.update(cx, |root, cx| {
                        root.sync_channel_attachments();
                        let apply = |list: &mut [Pending]| -> bool {
                            let mut changed = false;
                            for item in list {
                                if item.path != path {
                                    continue;
                                }
                                if let Some(decoded) = &decoded {
                                    if item.preview.is_none() {
                                        item.preview = Some(decoded.preview.clone());
                                        item.picture = Some(decoded.size);
                                        item.blurred = Arc::new(decoded.blurred.clone().into());
                                        changed = true;
                                    }
                                } else {
                                    changed |= item.picture.take().is_some();
                                }
                            }
                            changed
                        };
                        let mut updated = false;
                        if root.channel == target_channel {
                            updated |= apply(&mut root.pending_files);
                        } else if let Some(ch) = target_channel
                            && let Some(stored) = root.composer_draft.pending_files_for_mut(ch)
                        {
                            let _ = apply(stored);
                        }
                        for side in root.side_views_mut() {
                            updated |= apply(&mut side.draft.pending_files);
                            if let Some(command) = side.writing.slash.pending.as_mut() {
                                for (_, file) in &mut command.files {
                                    updated |= apply(std::slice::from_mut(file));
                                }
                            }
                        }
                        for files in root.post_files_mut() {
                            updated |= apply(files);
                        }
                        if let Some(command) = root.slash.pending.as_mut() {
                            for (_, file) in &mut command.files {
                                updated |= apply(std::slice::from_mut(file));
                            }
                        }
                        for file in root.form_files_mut() {
                            updated |= apply(std::slice::from_mut(file));
                        }
                        if updated {
                            cx.notify();
                        }
                    });
                }
            })
            .detach();
        }
    }

    pub(super) fn attach_files_for_inactive_channel(
        &mut self,
        channel: dc_state::Id,
        guild: Option<dc_state::Id>,
        paths: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let paths = super::plugin_hooks::auto_zipper::prepare_paths(paths);
        let sizes = file_sizes(&paths);
        let existing = self.composer_draft.pending_files_for(channel).len();
        if self.refuse_upload_for(&sizes, existing, guild) {
            cx.notify();
            return;
        }
        let (built, unfinished) = self.build_pending_batch(paths);
        self.composer_draft
            .pending_files_entry(channel)
            .extend(built);
        self.spawn_previews(unfinished, Some(channel), cx);
        cx.notify();
    }

    /// Files for the composer: the message's row, or a file option of the open command.
    pub(crate) fn attach_files(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let cropping = self.image_crop.crop.is_some() || self.image_crop.select.is_some();
        if self.command_takes_files() && !cropping {
            self.give_command_file(paths, cx);
        } else {
            self.attach_files_to_row(paths, cx);
        }
    }

    pub(super) fn attach_files_to_row(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.sync_channel_attachments();
        if super::plugin_hooks::better_image_editor::on()
            && let Some(purpose) = self
                .image_crop
                .crop
                .as_ref()
                .map(|crop| crop.purpose)
                .or_else(|| self.image_crop.select.as_ref().map(|select| select.purpose))
        {
            for path in &paths {
                let ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(str::to_ascii_lowercase)
                    .unwrap_or_default();
                if matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp")
                    && let Ok(bytes) = std::fs::read(path)
                {
                    let name = path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("dropped.png")
                        .to_owned();
                    self.better_image_editor_take_bytes(purpose, name, bytes, cx);
                    return;
                }
            }
        }
        // Not in the pinned client: AutoZipper packs listed extensions and dropped folders.
        let paths = super::plugin_hooks::auto_zipper::prepare_paths(paths);
        if super::plugin_hooks::file_upload::should_intercept_paths(
            &paths,
            self.current_upload_limit(),
        ) {
            self.file_upload_start_paths(paths, false, cx);
            return;
        }
        // A batch the official client refuses (empty, over the limit, too many) adds none of its files.
        let sizes = file_sizes(&paths);
        if self.refuse_upload(&sizes) {
            cx.notify();
            return;
        }
        let (built, unfinished) = self.build_pending_batch(paths);
        self.pending_files.extend(built);
        self.spawn_previews(unfinished, self.channel, cx);
        cx.notify();
    }

    /// Module 316576 (`es`): whether the account may attach files in `(guild, channel)`.
    /// Private channels (DMs and group DMs, excluding system/blocked 1:1 DMs) are allowed; guild channels and
    /// threads require an enabled composer with `ATTACH_FILES` and `SEND_MESSAGES` (or `SEND_MESSAGES_IN_THREADS`
    /// on the parent for unlocked, joined threads), and not behind an unaccepted NSFW/age gate.
    pub(super) fn can_attach_files_for(
        &self,
        guild: Option<dc_state::Id>,
        channel: dc_state::Id,
    ) -> bool {
        if self.spoiler_gating_channel() == Some(channel) {
            return false;
        }
        let Some(guild) = guild else {
            let Some(dm) = self
                .stores
                .private_channels
                .iter()
                .find(|known| known.id == channel)
            else {
                return false;
            };
            if dm.kind == 1
                && let Some(recipient) = dm
                    .recipients
                    .first()
                    .and_then(|user| self.stores.users.get(user))
                && (recipient.system || (dm.recipients.len() == 1 && self.is_blocked(recipient.id)))
            {
                return false;
            }
            return true;
        };
        if self
            .stores
            .guild(guild)
            .and_then(|known| known.channels.iter().find(|ch| ch.id == channel))
            .is_some_and(dc_state::Channel::is_forum)
        {
            return false;
        }
        self.chat_input_for(guild, channel)
            .is_some_and(|input| !input.disabled && input.can_upload())
    }

    /// Whether opening the main composer's native file picker is allowed in the current context.
    /// Unlike `upload_area_allowed` (module 738876), an active slash command still permits picking files, which then
    /// go to its file options, while settings/profile layers, NSFW gates, and channels without
    /// `ATTACH_FILES` / `SEND_MESSAGES` are blocked.
    pub(super) fn can_pick_files(&self) -> bool {
        if self.settings.is_some()
            || self.server_settings.is_some()
            || self.channel_settings.is_some()
            || self.profile_editor.is_some()
        {
            return false;
        }
        let Some(channel) = self.channel else {
            return false;
        };
        self.can_attach_files_for(self.guild, channel)
    }

    fn apply_picked_files(
        &mut self,
        target_channel: dc_state::Id,
        target_guild: Option<dc_state::Id>,
        target_user: Option<dc_state::Id>,
        paths: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        self.sync_channel_attachments();
        let current_user = self.stores.current_user.as_ref().map(|user| user.id);
        if target_user.is_some() && current_user != target_user {
            return;
        }
        if !self.can_attach_files_for(target_guild, target_channel) {
            return;
        }
        if self.channel == Some(target_channel) {
            self.attach_files(paths, cx);
        } else {
            self.attach_files_for_inactive_channel(target_channel, target_guild, paths, cx);
        }
    }

    fn pick_files_with(
        &mut self,
        open: impl FnOnce(
            PathPromptOptions,
            &'static [super::native_dialog::FileFilter],
            &gpui::App,
        ) -> tokio::sync::oneshot::Receiver<anyhow::Result<Option<Vec<PathBuf>>>>,
        cx: &mut Context<Self>,
    ) -> bool {
        self.sync_channel_attachments();
        let Some(target_channel) = self.channel else {
            return false;
        };
        if !self.can_pick_files() {
            return false;
        }
        let target_guild = self.guild;
        let target_user = self.stores.current_user.as_ref().map(|user| user.id);
        let view = self.view();
        let picked = open(
            PathPromptOptions {
                files: true,
                directories: false,
                multiple: true,
                prompt: None,
            },
            super::native_dialog::ALL_FILTERS,
            cx,
        );
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await {
                let _ = this.update(cx, |this, cx| {
                    // A view that closed or shows another channel since has left its files to the channel's own.
                    let view = view.filter(|kind| {
                        this.side_view(*kind)
                            .is_some_and(|side| side.channel == target_channel)
                    });
                    this.in_view(view, |this| {
                        this.apply_picked_files(
                            target_channel,
                            target_guild,
                            target_user,
                            paths,
                            cx,
                        );
                    });
                });
            }
        })
        .detach();
        true
    }

    /// The attach button: the system file dialog, several files allowed.
    pub(super) fn pick_files(&mut self, cx: &mut Context<Self>) {
        let _ = self.pick_files_with(super::native_dialog::open_paths, cx);
    }

    pub(super) fn on_drop_files(&mut self, paths: &ExternalPaths, cx: &mut Context<Self>) {
        self.attach_files(paths.paths().to_vec(), cx);
    }

    /// A file's card (module 914905): of the message, or of the command option `option`, which names it and only offers
    /// Remove Attachment (`canEdit` false).
    fn upload_card(
        &self,
        index: usize,
        pending: &Pending,
        option: Option<&super::slash::Opt>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let name = pending
            .name
            .strip_prefix(SPOILER_PREFIX)
            .unwrap_or(&pending.name)
            .to_owned();
        // An option's label is `body-md/normal` (16/20) in the row of the 14/18 name.
        let (label, label_size, label_line) = match option {
            Some(option) => {
                let text = format!("{}: {name}", option.display_name());
                let file = text.len() - name.len()..text.len();
                let brand = HighlightStyle {
                    color: Some(color("--text-brand").into()),
                    ..Default::default()
                };
                (
                    StyledText::new(text)
                        .with_highlights([(file, brand)])
                        .into_any_element(),
                    16.,
                    20.,
                )
            }
            None => (name.into_any_element(), 14., 18.),
        };
        let removed_option = option.map(|option| option.name.clone());
        let shrink = |height: f32| ((192. - label_line) / height).min(1.);
        let media = match (&pending.preview, pending.picture) {
            (Some(preview), Some(picture)) => {
                let (width, height) = fitted(picture);
                let scale = shrink(height);
                let (width, height) = (width * scale, height * scale);
                let cover = pending.cover();
                let shown = cover.clone().unwrap_or_else(|| preview.clone());
                let preview_for_lightbox = preview.clone();
                let filename_for_lightbox = pending.name.clone();
                let has_alt = pending
                    .description
                    .as_deref()
                    .is_some_and(|d| !d.trim().is_empty());
                let is_spoiler = pending.is_spoiler();
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .id(SharedString::from(format!("upload-media-{index}")))
                            // Module 914905: "Open expanded image view for {filename}", or "... with description
                            // {alt}" when the file has alt text. Clicking opens the plain local media viewer.
                            .aria_label(media_label(&pending.name, pending.description.as_deref()))
                            .w(px(width))
                            .h(px(height))
                            .rounded(px(8.))
                            .bg(color("--background-mod-subtle"))
                            .relative()
                            .cursor_pointer()
                            .on_click(self.on_view(cx, move |this, _, _, cx| {
                                this.open_local_picture(
                                    format!("{index}-{}", filename_for_lightbox),
                                    preview_for_lightbox.clone(),
                                    filename_for_lightbox.clone(),
                                    picture,
                                    cx,
                                );
                            }))
                            .child(img(shown).w(px(width)).h(px(height)).rounded(px(8.)))
                            // `QEW81z` "Alt" badge when alt description is set (`914905`).
                            .when(has_alt && cover.is_none(), |this| {
                                this.child(
                                    div()
                                        .absolute()
                                        .bottom(px(6.))
                                        .left(px(6.))
                                        .px(px(6.))
                                        .py(px(2.))
                                        .rounded(px(4.))
                                        .bg(hsla(0., 0., 0., 0.72))
                                        .text_size(px(11.))
                                        .font_weight(FontWeight(700.))
                                        .text_color(color("--white"))
                                        .child(dc_intl::t("QEW81z")),
                                )
                            })
                            // `F+x38C` "Spoiler" badge when marked spoiler without blur cover.
                            .when(is_spoiler && cover.is_none(), |this| {
                                this.child(
                                    div()
                                        .absolute()
                                        .top(px(6.))
                                        .left(px(6.))
                                        .px(px(6.))
                                        .py(px(2.))
                                        .rounded(px(4.))
                                        .bg(hsla(0., 0., 0., 0.72))
                                        .text_size(px(11.))
                                        .font_weight(FontWeight(700.))
                                        .text_color(color("--white"))
                                        .child(dc_intl::t("F+x38C")),
                                )
                            })
                            // `spoilerWarning_0_7_Rr`: a 20px-radius pill (60% black, padding 8 by 12) centred on the cover.
                            .when(cover.is_some(), |this| {
                                this.child(
                                    div()
                                        .absolute()
                                        .top_0()
                                        .left_0()
                                        .size_full()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(
                                            div()
                                                .px(px(12.))
                                                .py(px(8.))
                                                .rounded(px(20.))
                                                .bg(hsla(0., 0., 0., 0.6))
                                                .text_size(px(15.))
                                                .line_height(px(15.))
                                                .font_weight(FontWeight(600.))
                                                .text_color(rgb(0xe4e4e6))
                                                .child(dc_intl::uppercase(dc_intl::t("F+x38C"))),
                                        ),
                                )
                            }),
                    )
                    .into_any_element()
            }
            _ => {
                let icon_image = self.images.get(&kind_icon_key(pending.kind)).cloned();
                div()
                    .h(px(144.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .children(icon_image.map(|picture| img(picture).w(px(72.)).h(px(96.))))
                    .into_any_element()
            }
        };
        let action = |id: String, name: &str, tint: &str| {
            div()
                .debug_selector(|| id.clone())
                .id(SharedString::from(id))
                .size(px(32.))
                .p(px(4.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|style| style.bg(color("--interactive-background-hover")))
                .child(icon(name, 20., tint))
        };
        div()
            .relative()
            .flex_none()
            .w(px(218.))
            .h(px(218.))
            .p(px(9.))
            .rounded(px(8.))
            .bg(color("--background-surface-high"))
            .shadow(card_shadow())
            .children(super::settings::client_theme::surface_higher_cover(8.))
            // The border is a box of its own: an element's own border is drawn over its children, and it went across
            // the buttons in the corner.
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(color("--border-normal")),
            )
            .child(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(media)
                    .when(pending.preview.is_none(), |this| this.child(div().flex_1()))
                    .child(
                        div()
                            .h(px(8. + label_line))
                            .pt(px(8.))
                            .text_size(px(label_size))
                            .line_height(px(label_line))
                            .text_color(color("--text-default"))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(label),
                    ),
            )
            // `actionBar_JyxBSo`: pinned to the corner and pushed out by a quarter of its size.
            .child(
                div()
                    .absolute()
                    .top_0()
                    .right(px(-16.))
                    // The bar lies over the picture, which opens on a click of its own.
                    .block_mouse_except_scroll()
                    .h(px(34.))
                    .items_center()
                    .rounded(px(4.))
                    .bg(color("--background-surface-highest"))
                    .border_1()
                    .border_color(hsla(0., 0., 1., 0.08))
                    .flex()
                    .when(option.is_none(), |bar| {
                        bar
                            // Not in the pinned client: AnonymiseFileNames' switch, first in the bar (`plugin_hooks.rs`).
                            .children(super::plugin_hooks::anonymise_default().map(|default| {
                                let on = pending.anonymise.unwrap_or(default);
                                action(
                                    format!("upload-anonymise-{index}"),
                                    if on {
                                        "plugin_anon_on"
                                    } else {
                                        "plugin_anon_off"
                                    },
                                    "--interactive-text-default",
                                )
                                .on_click(self.on_view(
                                    cx,
                                    move |this, _, _, cx| {
                                        if let Some(pending) = this.pending_files.get_mut(index) {
                                            pending.anonymise = Some(!on);
                                        }
                                        cx.notify();
                                    },
                                ))
                            }))
                            .child(
                                self.with_tip(
                                    format!("upload-spoiler-tip-{index}"),
                                    super::tooltip::Tip::body(
                                        super::tooltip::Body::Text(dc_intl::t("cuurzA").into()),
                                        super::tooltip::Side::Top,
                                    ),
                                    action(
                                        format!("upload-spoiler-{index}"),
                                        // The eye becomes the slashed eye while the card is a spoiler.
                                        if pending.is_spoiler() {
                                            "eye_slash"
                                        } else {
                                            "upload_spoiler"
                                        },
                                        "--interactive-text-default",
                                    )
                                    .on_click(self.on_view(
                                        cx,
                                        move |this, _, _, cx| {
                                            if let Some(pending) = this.pending_files.get_mut(index) {
                                                pending.name = toggle_spoiler(&pending.name);
                                            }
                                            cx.notify();
                                        },
                                    )),
                                    cx,
                                ),
                            )
                            .child(
                                self.with_tip(
                                    format!("upload-modify-tip-{index}"),
                                    super::tooltip::Tip::body(
                                        super::tooltip::Body::Text(dc_intl::t("Y8ujqr").into()),
                                        super::tooltip::Side::Top,
                                    ),
                                    action(
                                        format!("upload-modify-{index}"),
                                        "upload_modify",
                                        "--interactive-text-default",
                                    )
                                    .on_click(self.on_view(
                                        cx,
                                        move |this, _, window, cx| {
                                            this.open_modify_attachment(index, window, cx)
                                        },
                                    )),
                                    cx,
                                ),
                            )
                            .children(
                                (super::plugin_hooks::remix_revived::on() && pending.kind == "image").then(
                                    || {
                                        let path_clone = pending.path.clone();
                                        self.with_tip(
                                            format!("upload-remix-tip-{index}"),
                                            super::tooltip::Tip::body(
                                                super::tooltip::Body::Text(dc_intl::tr("Remix Image").into()),
                                                super::tooltip::Side::Top,
                                            ),
                                            action(
                                                format!("upload-remix-{index}"),
                                                "clips_pencil",
                                                "--interactive-text-default",
                                            )
                                            .on_click(
                                                self.on_view(cx, move |this, _, _, cx| {
                                                    this.open_remix_from_path(
                                                        path_clone.clone(),
                                                        Some(index),
                                                        cx,
                                                    );
                                                }),
                                            ),
                                            cx,
                                        )
                                    },
                                ),
                            )
                    })
                    .child(
                        self.with_tip(
                            format!("upload-remove-tip-{index}"),
                            super::tooltip::Tip::body(
                                super::tooltip::Body::Text(dc_intl::t("vN7REz").into()),
                                super::tooltip::Side::Top,
                            ),
                            action(
                                format!("upload-remove-{index}"),
                                "upload_remove",
                                "--control-critical-secondary-text-default",
                            )
                            .on_click(self.on_view(
                                cx,
                                move |this, _, _, cx| {
                                    if let Some(option) = &removed_option {
                                        this.remove_command_file(option, cx);
                                    } else if index < this.pending_files.len() {
                                        this.pending_files.remove(index);
                                        this.on_pending_file_removed(index);
                                    }
                                    cx.notify();
                                },
                            )),
                            cx,
                        ),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn upload_area(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        // Module 102077 (`ChannelAttachmentArea` + `j` emptyOption_GdswDh):
        // when a slash command is active with ATTACHMENT (11) options, render one slot card per
        // active attachment option (`IJyOUf` / `JJzx48`, dashed 200x200 card, top-right option
        // name badge, or filled `"{name}: {filename}"` preview).
        let slash_attachment_cards = self.slash_attachment_option_cards(cx);
        let staged = self.staged_sticker_card(cx);
        if slash_attachment_cards.is_empty() && self.pending_files.is_empty() && staged.is_none() {
            return None;
        }
        let cards: Vec<AnyElement> = if !slash_attachment_cards.is_empty() {
            slash_attachment_cards
        } else {
            self.pending_files
                .iter()
                .enumerate()
                .map(|(index, pending)| self.upload_card(index, pending, None, cx))
                .chain(staged)
                .collect()
        };
        let handle = self.upload_scroll.clone();
        let count = cards.len();
        let viewport = handle.bounds().size.width;
        let overflows = viewport > px(0.) && px(row_content_width(count)) > viewport;
        Some(
            div()
                .flex()
                .flex_col()
                .child(
                    div()
                        .id("upload-row")
                        .flex()
                        .gap(px(24.))
                        .pt(px(20.))
                        .pl(px(10.))
                        .pb(px(10.))
                        .pr(px(ROW_TAIL))
                        // The area is 14px narrower than the composer's outer box: 612 in a 626 box
                        // (`scrollableContainer_2x8-Qn` and `channelAttachmentArea_iH8bsl`, row-three-scroll).
                        .mr(px(12.))
                        .overflow_x_scroll()
                        .track_scroll(&handle)
                        .on_scroll({
                            let wheel_handle = handle.clone();
                            move |event: &gpui::ScrollEvent, _, cx| {
                                let max_x = f32::from(wheel_handle.max_offset().x);
                                if max_x <= 0.5 {
                                    return;
                                }
                                let delta = event.delta.pixel_delta(px(20.));
                                let dx = f32::from(delta.x);
                                let dy = f32::from(delta.y);
                                let move_x = if dx.abs() > 0.01 { dx } else { dy };
                                if move_x.abs() <= 0.01 {
                                    return;
                                }
                                let cur = wheel_handle.offset();
                                let next_x = (f32::from(cur.x) + move_x).clamp(-max_x, 0.);
                                wheel_handle.set_offset(point(px(next_x), cur.y));
                                cx.stop_propagation();
                            }
                        })
                        .children(cards),
                )
                .when(overflows, |this| {
                    this.child(upload_scrollbar(handle.clone()))
                })
                // The scrollbar takes room only when the row overflows: ask for another frame once that changes.
                .child(
                    canvas(
                        |_, _, _| {},
                        move |_, _, window, _| {
                            if (handle.max_offset().x > px(0.)) != overflows {
                                window.refresh();
                            }
                        },
                    )
                    .absolute()
                    .size_0(),
                )
                .into_any_element(),
        )
    }

    /// The cards of the open command's file options (`j` in module 102077): a dashed one that takes a file, or the
    /// file it was given.
    fn slash_attachment_option_cards(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(pending) = self.slash.pending.as_ref() else {
            return Vec::new();
        };
        pending
            .file_cards()
            .into_iter()
            .enumerate()
            .map(|(index, opt)| match pending.file(&opt.name) {
                Some(file) => self.upload_card(index, file, Some(opt), cx),
                None => self.empty_option_card(index, opt, cx),
            })
            .collect()
    }

    /// `emptyOption_GdswDh` over `upload_JyxBSo`: 200px of content, 8px of padding and a 2px dashed border, which
    /// turns `--text-link` with the option's name while files are over it.
    fn empty_option_card(
        &self,
        index: usize,
        opt: &super::slash::Opt,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = format!("slash-file-{index}");
        let group = SharedString::from(id.clone());
        let (picked, dropped) = (opt.name.clone(), opt.name.clone());
        let art = self.images.get(OPTION_ART.0).cloned();
        div()
            .debug_selector(|| id.clone())
            .id(group.clone())
            .group(group.clone())
            .relative()
            .flex_none()
            .w(px(220.))
            .h(px(220.))
            .p(px(8.))
            .rounded(px(8.))
            .bg(color("--background-surface-high"))
            .border_2()
            .border_dashed()
            .border_color(color("--text-default"))
            .shadow(card_shadow())
            .children(super::settings::client_theme::bordered_higher_cover(8., 2.))
            .drag_over::<ExternalPaths>(|style, _, _, _| style.border_color(color("--text-link")))
            .cursor_pointer()
            .flex()
            .on_click(self.on_view(cx, move |this, _, _, cx| {
                this.pick_command_file_with(&picked, super::native_dialog::open_paths_with, cx);
            }))
            .on_drop(self.on_view(cx, move |this, paths: &ExternalPaths, _, cx| {
                this.drop_on_command_option(&dropped, paths, cx);
            }))
            // `commandOptionContainer_GdswDh`: 80% wide, centred.
            .child(
                div()
                    .m_auto()
                    .w(px(160.))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .h(px(100.))
                            .flex()
                            .justify_center()
                            .children(art.map(|art| img(art).w(px(160.)).h(px(100.)))),
                    )
                    .child(
                        div()
                            .text_center()
                            .text_size(px(14.))
                            .line_height(px(18.))
                            .text_color(color("--text-default"))
                            .child(slash_attachment_help_text(
                                file_types_text(&opt.file_types).as_deref(),
                            )),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .top(px(8.))
                    .right(px(8.))
                    .px(px(6.))
                    .py(px(2.))
                    .rounded(px(4.))
                    .bg(super::settings::client_theme::solid(
                        "--background-base-lowest",
                    ))
                    .text_color(color("--text-default"))
                    .group_drag_over::<ExternalPaths>(group, |style| {
                        style.text_color(color("--text-link"))
                    })
                    .child(crate::emoji_font::name(opt.display_name().to_owned())),
            )
            .into_any_element()
    }
}

/// `optionIcon_GdswDh`, 100px tall: its key among the pictures and its file under `/assets/`.
pub(super) const OPTION_ART: (&str, &str) = ("filekind:command-option", "27c3681a77f271c6.svg");

pub(super) fn option_art_url() -> String {
    format!("{}/assets/{}", pin::WEBAPP_ORIGIN, OPTION_ART.1)
}

/// `--shadow-low` as the cards draw it.
fn card_shadow() -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: hsla(0., 0., 0., 0.14),
        offset: point(px(0.), px(1.)),
        blur_radius: px(4.),
        spread_radius: px(0.),
        inset: false,
    }]
}

/// Help copy for an empty `102077` slash-command attachment option slot (`IJyOUf` / `JJzx48`).
pub(super) fn slash_attachment_help_text(types: Option<&str>) -> String {
    match types.filter(|s| !s.is_empty()) {
        Some(t) => dc_intl::format(
            "JJzx48",
            &[("types", dc_intl::Arg::Str(std::borrow::Cow::Borrowed(t)))],
        ),
        None => dc_intl::t("IJyOUf").to_owned(),
    }
}

/// The kinds of file an option can name, with their word and their extensions (module 424170).
const FILE_TYPES: [(&str, &str, &[&str]); 3] = [
    (
        "image",
        "0r2WwT",
        &["png", "gif", "jpg", "jpeg", "jfif", "webp", "avif"],
    ),
    ("video", "al+5qH", &["mp4", "mov", "qt", "webm"]),
    (
        "audio",
        "Kzll3E",
        &["mp3", "m4a", "wav", "ogg", "opus", "flac"],
    ),
];

/// `allowedExtensions` of module 424170, without their dot; empty when every file is allowed.
fn file_type_extensions(types: &[String]) -> Vec<&str> {
    let mut extensions: Vec<&str> = types
        .iter()
        .filter_map(|kind| kind.strip_prefix('.'))
        .collect();
    for (kind, _, own) in FILE_TYPES {
        if types.iter().any(|known| known == kind) {
            extensions.extend(own);
        }
    }
    extensions
}

/// `validateFilenames` of module 424170.
pub(super) fn file_type_allowed(types: &[String], filename: &str) -> bool {
    let extensions = file_type_extensions(types);
    let name = filename.to_lowercase();
    extensions.is_empty()
        || extensions
            .iter()
            .any(|extension| name.ends_with(&format!(".{extension}")))
}

/// `typesFormattedString` of module 424170: "image, video, or .pdf".
pub(super) fn file_types_text(types: &[String]) -> Option<String> {
    let mut words: Vec<&str> = FILE_TYPES
        .iter()
        .filter(|(kind, _, _)| types.iter().any(|known| known == kind))
        .map(|(_, word, _)| dc_intl::t(word))
        .collect();
    let mut extensions: Vec<&str> = types
        .iter()
        .map(String::as_str)
        .filter(|kind| kind.starts_with('.'))
        .collect();
    extensions.sort_unstable();
    words.extend(extensions);
    match words.as_slice() {
        [] => None,
        [one] => Some((*one).to_owned()),
        [one, two] => Some(format!("{one} or {two}")),
        [first @ .., last] => Some(dc_intl::msg!("Z5Vt52", maxAge = first.join(", "), maxUses = last)),
    }
}

/// The filters of an option's file dialog, as `(name, spec)` pairs: its extensions, then every file.
pub(super) fn file_type_filters(types: &[String]) -> Vec<(String, String)> {
    let spec = file_type_extensions(types)
        .iter()
        .map(|extension| format!("*.{extension}"))
        .collect::<Vec<_>>()
        .join(";");
    (!spec.is_empty())
        .then(|| (spec.clone(), spec))
        .into_iter()
        .chain(
            super::native_dialog::ALL_FILTERS
                .iter()
                .map(|filter| (filter.name.to_owned(), filter.spec.to_owned())),
        )
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{
        Pending, file_kind, file_type_allowed, file_type_filters, file_types_text, spoiler_bake,
        slash_attachment_help_text, toggle_spoiler,
    };

    #[test]
    fn slash_attachment_102077_help_and_validation() {
        assert_eq!(
            slash_attachment_help_text(None),
            "Drag and drop or click to upload file"
        );
        assert!(slash_attachment_help_text(Some("image")).contains("image"));
        for k in [
            "IJyOUf", "JJzx48", "0r2WwT", "al+5qH", "Kzll3E", "azO1Pe", "5U9LSo", "GRdFni",
            "JZJQL2", "fxEKdS", "9h1/1p",
        ] {
            assert!(dc_intl::has_key(k), "missing 102077 key {k}");
        }
    }

    #[test]
    fn a_picture_is_covered_only_under_the_spoiler_mark() {
        let folder = std::env::temp_dir().join(format!("gravecord-cover-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let picture = image::RgbaImage::from_fn(300, 90, |x, y| image::Rgba([x as u8, y as u8, 7, 255]));
        let path = folder.join("cat.png");
        picture.save(&path).unwrap();
        let mut card = Pending::new(path.clone()).unwrap();
        assert_eq!(card.picture, Some((300, 90)));
        assert!(card.cover().is_none());
        card.name = toggle_spoiler(&card.name);
        let cover = card.cover().unwrap();
        assert_eq!(cover.bytes(), spoiler_bake(picture.into()).unwrap().bytes());
        assert!(std::sync::Arc::ptr_eq(&cover, &card.cover().unwrap()));

        // The header is whole, the rest is not.
        let bytes = std::fs::read(&path).unwrap();
        std::fs::write(&path, &bytes[..60]).unwrap();
        card = Pending::new(path).unwrap();
        card.name = toggle_spoiler(&card.name);
        assert!(card.picture.is_some() && card.cover().is_none());
        let _ = std::fs::remove_dir_all(folder);
    }

    #[test]
    fn file_types_are_checked_and_named_as_module_424170_does() {
        let types = |list: &[&str]| -> Vec<String> { list.iter().map(|&t| t.to_owned()).collect() };
        assert!(file_type_allowed(&[], "anything"));
        assert!(file_type_allowed(&types(&["image"]), "Photo.PNG"));
        assert!(!file_type_allowed(&types(&["image"]), "png"));
        assert!(!file_type_allowed(&types(&["image"]), "notes.txt"));
        assert!(file_type_allowed(&types(&["image", ".tar.gz"]), "a.tar.gz"));
        // A word that is no kind and has no dot allows everything, as an empty list does.
        assert!(file_type_allowed(&types(&["model"]), "notes.txt"));
        assert_eq!(file_types_text(&[]), None);
        assert_eq!(file_types_text(&types(&["video"])).as_deref(), Some("video"));
        assert_eq!(
            file_types_text(&types(&[".zip", "image"])).as_deref(),
            Some("image or .zip")
        );
        assert_eq!(
            file_types_text(&types(&[".zip", ".pdf", "audio"])).as_deref(),
            Some("audio, .pdf, or .zip")
        );
        let filters = file_type_filters(&types(&["video"]));
        assert_eq!(filters[0].1, "*.mp4;*.mov;*.qt;*.webm");
        assert_eq!(filters.len(), 2);
        assert_eq!(file_type_filters(&[]).len(), 1);
    }

    #[test]
    fn the_spoiler_mark_switches_on_and_off() {
        assert_eq!(toggle_spoiler("cat.png"), "SPOILER_cat.png");
        assert_eq!(toggle_spoiler("SPOILER_cat.png"), "cat.png");
    }

    #[test]
    fn kinds_follow_the_official_table() {
        assert_eq!(file_kind("notes.txt", None), "document");
        assert_eq!(file_kind("main.rs.bak", None), "unknown");
        assert_eq!(file_kind("build.sh", None), "code");
        assert_eq!(file_kind("shot.png", Some("image/png")), "image");
        assert_eq!(file_kind("logo.svg", Some("image/svg+xml")), "webcode");
        assert_eq!(file_kind("pack.tar.gz", None), "archive");
        assert_eq!(file_kind("clip.aep", None), "ae");
    }
}

#[cfg(all(test, feature = "capture"))]
#[path = "uploads/window_tests.rs"]
mod window_tests;

#[cfg(test)]
mod media_label_tests {
    /// Module 914905's accessible names of an upload card's picture.
    #[test]
    fn the_picture_is_named_by_its_file_and_alt_text() {
        assert_eq!(
            super::media_label("cat.png", None),
            "Open expanded image view for cat.png"
        );
        assert_eq!(
            super::media_label("", Some("")),
            "Open expanded image view for uploaded image"
        );
        assert!(super::media_label("cat.png", Some("a cat")).contains("a cat"));
    }
}
