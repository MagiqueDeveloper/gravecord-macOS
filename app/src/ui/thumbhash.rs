//! What a picture's box shows while the picture loads (the Image component, module 251843): the message's ThumbHash
//! placeholder at the size of the box (module 710793, decoded as the worker of module 885062 does) and, from two
//! seconds on, the turning circle in the corner.

use super::motion::{self, Ease};
use super::{Root, checkpoint};
use base64::Engine as _;
use gpui::{AnyElement, App, IntoElement, RenderImage, div, img, prelude::*, px};
use std::{cell::RefCell, collections::HashMap, f32::consts::PI, sync::Arc};

/// Loading pictures remembered. More than a view shows at once: what goes are pictures scrolled away while loading.
const KEPT: usize = 64;
/// The circle shows on a picture that takes longer than this, and fades in over `CIRCLE_FADE_MS`.
const CIRCLE_AFTER_MS: f64 = 2000.;
const CIRCLE_FADE_MS: f64 = 800.;

/// A picture whose box was drawn without it. Its placeholder leaves the texture atlas with it.
struct Loading {
    /// When the box was first and last drawn, on the motion clock.
    since: f64,
    seen: f64,
    placeholder: Option<Arc<RenderImage>>,
}

thread_local! {
    static LOADING: RefCell<HashMap<String, Loading>> = RefCell::new(HashMap::new());
}

/// `U` of module 344390: width over height.
fn aspect(hash: &[u8]) -> f32 {
    let alpha = hash[2] & 0x80 != 0;
    let long = if alpha { 5. } else { 7. };
    let side = f32::from(hash[3] & 7);
    if hash[4] & 0x80 != 0 {
        long / side
    } else {
        side / long
    }
}

/// The hash as RGBA pixels, at most 32 on the long side: `r(bytes, {detail: 1, pop: 1.1})` of module 885062. `None` for
/// bytes that are no ThumbHash.
fn decode(hash: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    if hash.len() < 5 {
        return None;
    }
    let head = u32::from(hash[0]) | u32::from(hash[1]) << 8 | u32::from(hash[2]) << 16;
    let tail = u32::from(hash[3]) | u32::from(hash[4]) << 8;
    let unit = |value: u32, shift: u32, mask: u32| (value >> shift & mask) as f32;
    let has_alpha = head >> 23 != 0;
    let landscape = tail >> 15 != 0;
    if tail & 7 == 0 || (has_alpha && hash.len() < 6) {
        return None;
    }
    let long = if has_alpha { 5 } else { 7 };
    let side = (tail & 7) as usize;
    let (across, down) = if landscape { (long, side) } else { (side, long) };
    let (across, down) = (across.max(3), down.max(3));

    let mut nibbles = hash[if has_alpha { 6 } else { 5 }..]
        .iter()
        .flat_map(|byte| [byte & 15, byte >> 4]);
    // The coefficients of one channel with their place, all of them read: the next channel starts after the last.
    let mut channel = |across: usize, down: usize, scale: f32| {
        let mut out = Vec::new();
        for y in 0..down {
            let mut x = usize::from(y == 0);
            while x * down < across * (down - y) {
                out.push((x, y, (f32::from(nibbles.next()?) / 7.5 - 1.) * scale));
                x += 1;
            }
        }
        Some(out)
    };
    // `detail: 1` draws only the first step of the brightness, at half its scale.
    let mut light = channel(across, down, unit(head, 18, 31) / 31. / 2.)?;
    light.retain(|(x, y, _)| *x <= 1 && *y <= 1);
    let warm = channel(3, 3, unit(tail, 3, 63) / 63. * 1.1)?;
    let red = channel(3, 3, unit(tail, 9, 63) / 63. * 1.1)?;
    let (alpha_mean, alpha) = if has_alpha {
        (
            f32::from(hash[5] & 15) / 15.,
            channel(5, 5, f32::from(hash[5] >> 4) / 15.)?,
        )
    } else {
        (1., Vec::new())
    };

    let ratio = aspect(hash);
    let width = (if ratio > 1. { 32. } else { 32. * ratio }).round() as u32;
    let height = (if ratio > 1. { 32. / ratio } else { 32. }).round() as u32;
    // cos(pi / size * (at + 0.5) * step) for the steps a channel can have.
    let waves = |size: u32| -> Vec<[f32; 5]> {
        (0..size)
            .map(|at| std::array::from_fn(|step| (PI / size as f32 * (at as f32 + 0.5) * step as f32).cos()))
            .collect()
    };
    let (columns, rows) = (waves(width), waves(height));
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for row in &rows {
        for column in &columns {
            let sum = |mean: f32, terms: &[(usize, usize, f32)]| {
                terms.iter().fold(mean, |sum, (x, y, scale)| {
                    // Twice, the first row included, as the client does.
                    sum + scale * column[*x] * row[*y] * 2.
                })
            };
            let l = sum(unit(head, 0, 63) / 63., &light);
            let p = sum(unit(head, 6, 63) / 31.5 - 1., &warm);
            let q = sum(unit(head, 12, 63) / 31.5 - 1., &red);
            let a = sum(alpha_mean, &alpha);
            let b = l - 2. / 3. * p;
            let r = (3. * l - b + q) / 2.;
            pixels.extend([r, r - q, b, a].map(|v| (v.clamp(0., 1.) * 255.) as u8));
        }
    }
    Some((width, height, pixels))
}

fn picture(hash: &str) -> Option<Arc<RenderImage>> {
    let bytes = base64::engine::general_purpose::STANDARD.decode(hash).ok()?;
    let (width, height, mut pixels) = decode(&bytes)?;
    // The renderer takes BGRA.
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let frame = image::RgbaImage::from_raw(width, height, pixels)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(frame)])))
}

/// Takes `key` out of the loading pictures and frees its placeholder once the current draw is over.
fn forget(key: &str, cx: &mut App) {
    if let Some(Loading { placeholder: Some(image), .. }) = LOADING.with_borrow_mut(|all| all.remove(key)) {
        cx.defer(move |cx| cx.drop_image(image, None));
    }
}

/// How visible the circle is `waited` ms into the load.
fn circle_opacity(waited: f64) -> f32 {
    Ease::Ease.apply((waited - CIRCLE_AFTER_MS) / CIRCLE_FADE_MS) as f32
}

impl Root {
    /// The layer of a picture's box while the picture `key` is `loading`. The box must be positioned; `corners` are
    /// its radii, clockwise from the top left.
    pub(super) fn picture_loading(
        &self,
        key: &str,
        loading: bool,
        placeholder: Option<&str>,
        corners: [f32; 4],
        cx: &mut App,
    ) -> Option<AnyElement> {
        if !loading {
            forget(key, cx);
            return None;
        }
        let now = motion::now();
        let (since, placeholder, oldest) = LOADING.with_borrow_mut(|all| {
            let entry = all.entry(key.to_owned()).or_insert_with(|| Loading {
                since: now,
                seen: now,
                placeholder: placeholder.and_then(picture),
            });
            entry.seen = now;
            let (since, placeholder) = (entry.since, entry.placeholder.clone());
            let oldest = (all.len() > KEPT)
                .then(|| all.iter().min_by(|a, b| a.1.seen.total_cmp(&b.1.seen)))
                .flatten()
                .map(|(key, _)| key.clone());
            (since, placeholder, oldest)
        });
        if let Some(oldest) = oldest {
            forget(&oldest, cx);
        }
        let shown = circle_opacity(now - since);
        if shown <= 0. {
            motion::keep_animating_here_from(since + CIRCLE_AFTER_MS + 1.);
        }
        let layer = div()
            .absolute()
            .inset_0()
            .children(placeholder.map(|picture| {
                let [tl, tr, br, bl] = corners.map(px);
                img(picture)
                    .rounded_tl(tl)
                    .rounded_tr(tr)
                    .rounded_br(br)
                    .rounded_bl(bl)
                    .absolute()
                    .inset_0()
                    .size_full()
                    .object_fit(gpui::ObjectFit::Fill)
            }))
            // `imageLoadingOverlay_W6wEGA`.
            .when(shown > 0., |this| {
                this.child(
                    div()
                        .absolute()
                        .top(px(4.))
                        .right(px(4.))
                        .size(px(24.))
                        .p(px(3.))
                        .rounded_full()
                        .bg(super::color("--opacity-black-48"))
                        .opacity(shown)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .opacity(0.75)
                                .child(checkpoint::checkpoint_spinner(gpui::rgb(0xffffff))),
                        ),
                )
            });
        Some(layer.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hash, size, and the first, middle and last pixel.
    type Sample = (&'static str, (u32, u32), [[u8; 4]; 3]);
    const SAMPLES: [Sample; 3] = [
        (
            "n0gKFIKAlGtheYVyiJeUfyn6iA==",
            (32, 18),
            [[124, 81, 67, 255], [147, 115, 119, 255], [177, 139, 141, 255]],
        ),
        (
            "pZUCLI4xhpaEeIdwjHhwdQdYhw==",
            (32, 18),
            [[100, 102, 246, 255], [164, 90, 194, 255], [222, 58, 167, 255]],
        ),
        (
            "OQgKDIJNmcWkhmhoeU+HcI8H9w==",
            (32, 18),
            [[243, 240, 238, 255], [227, 231, 233, 255], [249, 229, 216, 255]],
        ),
    ];

    /// The samples were computed with the client's own decoder (modules 885062 and 344390).
    #[test]
    fn placeholders_decode_as_the_client_decodes_them() {
        for (hash, size, corners) in SAMPLES {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(hash)
                .unwrap();
            let (width, height, pixels) = decode(&bytes).unwrap();
            assert_eq!((width, height), size, "{hash}");
            let last = ((width * height - 1) * 4) as usize;
            let middle = ((height / 2 * width + width / 2) * 4) as usize;
            for (at, expected) in [0, middle, last].into_iter().zip(corners) {
                for (channel, value) in expected.into_iter().enumerate() {
                    // The client counts in doubles.
                    assert!(
                        pixels[at + channel].abs_diff(value) <= 1,
                        "{hash} at {at}: {:?}, not {expected:?}",
                        &pixels[at..at + 4]
                    );
                }
            }
        }
    }

    #[test]
    fn bytes_that_are_no_hash_draw_nothing() {
        assert!(decode(&[]).is_none());
        assert!(decode(&[1, 2, 3, 4]).is_none());
        assert!(decode(&[0; 24]).is_none());
        assert!(decode(&[0xff; 6]).is_none());
        assert!(picture("not base64").is_none());
    }

    #[test]
    fn the_circle_waits_two_seconds() {
        assert_eq!(circle_opacity(0.), 0.);
        assert_eq!(circle_opacity(2000.), 0.);
        assert!(circle_opacity(2400.) > 0.5);
        assert_eq!(circle_opacity(2800.), 1.);
    }
}

#[cfg(all(test, feature = "capture"))]
mod chat_tests {
    use super::super::{Root, image_retry::Failure};
    use super::LOADING;
    use crate::net::{Request, Update, request_channel};
    use gpui::{px, size};
    use serde_json::{Value, json};

    const HASHES: [&str; 2] = ["n0gKFIKAlGtheYVyiJeUfyn6iA==", "pZUCLI4xhpaEeIdwjHhwdQdYhw=="];

    fn message(n: u64) -> Value {
        json!({
            "id": (1000 + n).to_string(), "channel_id": "41", "type": 0, "content": "",
            "author": {"id": "4", "username": "a"},
            "timestamp": format!("2026-01-01T10:{n:02}:00Z"),
            "attachments": [{
                "id": (70 + n).to_string(), "filename": "a.png", "size": 900,
                "content_type": "image/png", "width": 400, "height": 225,
                // Every other one has a version the client does not draw.
                "placeholder": HASHES[(n % 2) as usize], "placeholder_version": 1 + n % 2,
                "url": "https://cdn.discordapp.com/attachments/41/7/a.png",
                "proxy_url": "https://media.discordapp.net/attachments/41/7/a.png",
            }],
        })
    }

    /// Opens a DM of twelve pictures read up to message `1000 + read`: the pictures asked for, in order.
    fn open_dm(read: u64) -> Vec<u64> {
        let open = move || {
            let mut app = gpui::TestAppContext::single();
            let (requests, mut queue) = request_channel();
            let (updates, _) = tokio::sync::mpsc::unbounded_channel();
            let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));
            cx.simulate_resize(size(px(1280.), px(720.)));
            let page: Vec<Value> = (0..12).rev().map(message).collect();
            root.update(cx, |root, cx| {
                root.stores.dispatch(
                    "READY",
                    &json!({
                        "user": {"id": "1", "username": "me"},
                        "guilds": [],
                        "read_state": {"entries": [
                            {"id": "41", "last_message_id": (1000 + read).to_string(), "mention_count": 0}
                        ]},
                        "private_channels": [{
                            "id": "41", "type": 1, "last_message_id": "1011",
                            "recipients": [{"id": "4", "username": "a"}]
                        }]
                    }),
                );
                root.ready = true;
                root.select_home(Some(41));
                root.update(Update::Messages { channel: 41, page: json!(page), started_ms: 0 }, cx);
            });
            let asked = std::iter::from_fn(|| queue.try_recv())
                .filter_map(|request| match request {
                    Request::Image { key, .. } => key.strip_prefix("attachment:")?.parse().ok(),
                    _ => None,
                })
                .collect();

            for _ in 0..3 {
                root.update(cx, |_, cx| cx.notify());
                cx.run_until_parked();
            }
            LOADING.with_borrow(|all| {
                assert!(!all.is_empty());
                for (key, loading) in all {
                    // The pictures of even messages have the version the client draws.
                    let even = key.ends_with(['0', '2', '4', '6', '8']);
                    assert_eq!(loading.placeholder.is_some(), even, "{key}");
                }
            });
            // A picture that failed for good shows its error instead.
            LOADING.with_borrow_mut(|all| all.clear());
            root.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
            let drawn = LOADING.with_borrow(|all| all.keys().next().cloned().unwrap());
            root.update(cx, |root, cx| {
                let (key, failure) = (drawn.clone(), Failure::Permanent);
                root.update(Update::ImageFailed { key, failure, source: None }, cx);
                cx.notify();
            });
            cx.run_until_parked();
            assert!(!LOADING.with_borrow(|all| all.contains_key(&drawn)));
            asked
        };
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(open)
            .unwrap()
            .join()
            .unwrap()
    }

    #[test]
    fn a_channel_asks_for_the_pictures_it_shows_first() {
        // Read: the view opens at the bottom.
        assert_eq!(open_dm(11), (70..82).rev().collect::<Vec<u64>>());
        // Unread after the fourth message: at the NEW line.
        let from_the_new_line = (74..82).chain((70..74).rev());
        assert_eq!(open_dm(3), from_the_new_line.collect::<Vec<u64>>());
    }
}
