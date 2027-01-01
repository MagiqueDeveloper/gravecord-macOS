use super::*;
use crate::ui::settings::Choice;
use dc_tokens::Theme;
use gpui::{Entity, TestAppContext, VisualContext as _, VisualTestContext};
use std::sync::atomic::Ordering::Relaxed;

/// A looping GIF whose frame `n` has a red of about `n * 40`, each shown `delay_ms`.
fn gif(frames: u8, (width, height): (u32, u32), delay_ms: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    {
        let mut encoder = image::codecs::gif::GifEncoder::new(&mut bytes);
        encoder
            .set_repeat(image::codecs::gif::Repeat::Infinite)
            .unwrap();
        let frames = (0..frames).map(|index| {
            image::Frame::from_parts(
                RgbaImage::from_pixel(width, height, image::Rgba([index * 40, 0, 0, 255])),
                0,
                0,
                image::Delay::from_numer_denom_ms(delay_ms, 1),
            )
        });
        encoder.encode_frames(frames).unwrap();
    }
    bytes
}

/// The number of the frame a BGRA picture shows.
fn number(pixels: &[u8]) -> u8 {
    ((u32::from(pixels[2]) + 20) / 40) as u8
}

fn numbers(clip: &mut Clip, count: usize) -> Vec<(u8, u64)> {
    (0..count)
        .map_while(|_| clip.next())
        .map(|frame| (number(frame.pixels.as_raw()), frame.lasts.as_millis() as u64))
        .collect()
}

fn css(file: &[u8], more: &str) -> String {
    use base64::Engine as _;
    let data = base64::engine::general_purpose::STANDARD.encode(file);
    format!(
        ":root {{ {more} }} .bg_Fd0FEH {{ background-image: url(\"data:image/gif;base64,{data}\"); }}"
    )
}

/// The wallpaper of a theme with this file on it.
fn wallpaper_of(file: &[u8], more: &str) -> Backdrop {
    let _theme = themes::TestQuickCssGuard::install(&css(file, more));
    let _ = themes::take_pending_fetches(Theme::Darker);
    themes::backdrop_image(Theme::Darker).expect("the wallpaper is read")
}

#[test]
fn frames_come_in_order_for_their_own_time_and_start_over() {
    let mut clip = Clip::open(gif(3, (4, 2), 50), (4, 2)).unwrap();
    assert_eq!(
        numbers(&mut clip, 7),
        [(0, 50), (1, 50), (2, 50), (0, 50), (1, 50), (2, 50), (0, 50)]
    );
}

#[test]
fn a_loop_faster_than_thirty_frames_leaves_frames_out_and_keeps_its_length() {
    let mut clip = Clip::open(gif(6, (4, 2), 20), (4, 2)).unwrap();
    assert_eq!(numbers(&mut clip, 4), [(1, 40), (3, 40), (5, 40), (1, 40)]);
}

#[test]
fn decoding_takes_no_more_than_half_a_core() {
    let ms = Duration::from_millis;
    let mut pace = Pace::default();
    let shown: Vec<_> = [(40, 25), (40, 25), (40, 10), (40, 25), (40, 25)]
        .into_iter()
        .map(|(lasts, work)| pace.lasts(ms(lasts), ms(work)).as_millis())
        .collect();
    // The 20 ms the quick frame left over pay for the two after it.
    assert_eq!(shown, [50, 50, 40, 40, 40]);
    assert_eq!(pace.lasts(ms(40), ms(25)), ms(50));
    // A long pause saves up no more than its limit.
    assert_eq!(pace.lasts(ms(60_000), ms(1)), ms(60_000));
    assert_eq!(pace.lasts(ms(40), ms(300)), ms(100));
}

#[test]
fn a_file_that_plays_twice_ends_on_its_last_frame() {
    let mut file = gif(3, (4, 2), 50);
    let at = file.windows(11).position(|w| w == b"NETSCAPE2.0").unwrap();
    file[at + 13] = 1;
    let mut clip = Clip::open(file, (4, 2)).unwrap();
    let shown: Vec<u8> = numbers(&mut clip, 20).into_iter().map(|(n, _)| n).collect();
    assert_eq!(shown, [0, 1, 2, 0, 1, 2]);
}

/// An animated PNG and WebP play the same way, and a frame comes at the size of the still picture.
#[test]
fn png_and_webp_files_play_and_frames_are_scaled_to_the_still_picture() {
    let mut png = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png, 4, 2);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_animated(3, 0).unwrap();
        encoder.set_frame_delay(50, 1000).unwrap();
        let mut writer = encoder.write_header().unwrap();
        for index in 0..3u8 {
            writer
                .write_image_data(&[index * 40, 0, 0, 255].repeat(8))
                .unwrap();
        }
    }
    let mut clip = Clip::open(png, (4, 2)).unwrap();
    assert_eq!(numbers(&mut clip, 4), [(0, 50), (1, 50), (2, 50), (0, 50)]);

    const LOOP: &[u8] = include_bytes!("../../../assets/branding/gravecord/spinner.webp");
    let mut clip = Clip::open(LOOP.to_vec(), (20, 10)).unwrap();
    for _ in 0..3 {
        assert_eq!(clip.next().unwrap().pixels.dimensions(), (20, 10));
    }
}

/// The frame on show and the next one: the thread decodes nothing it was not asked for, however long the loop is.
#[test]
fn one_frame_is_decoded_ahead_of_the_one_on_show() {
    let folder = std::env::temp_dir().join(format!("gravecord-wallpaper-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let file = folder.join("ahead.gif");
    std::fs::write(&file, gif(6, (4, 2), 50)).unwrap();
    let mut decoder = Decoder::start(Arc::new(AnimatedPicture {
        file: file.clone(),
        size: (4, 2),
    }))
    .unwrap();
    for shown in 0..20u8 {
        decoder.ask();
        decoder.ask();
        let frame = decoder.frames.borrow_mut().blocking_recv().unwrap();
        decoder.asked = false;
        assert_eq!(number(frame.pixels.as_raw()), shown % 6);
        std::thread::sleep(Duration::from_millis(3));
        assert_eq!(decoder.work.frames.load(Relaxed), u64::from(shown) + 1);
    }
    let work = Arc::downgrade(&decoder.work);
    drop(decoder);
    let until = Instant::now() + Duration::from_secs(5);
    while work.upgrade().is_some() {
        assert!(Instant::now() < until, "the thread ends with its decoder");
        std::thread::sleep(Duration::from_millis(2));
    }
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn only_a_file_with_frames_and_no_blur_plays() {
    let still = wallpaper_of(&gif(1, (4, 2), 50), "");
    assert!(still.animation.is_none(), "one frame is a still picture");
    let blurred = wallpaper_of(&gif(3, (4, 2), 50), "--background-blur: 8px;");
    assert!(blurred.animation.is_none(), "a blurred one stays still");
    let played = wallpaper_of(&gif(3, (4, 2), 50), "");
    assert_eq!(played.animation.unwrap().size, (4, 2));
    assert!(!played.image.is_transient(), "it starts as the still picture");
}

#[test]
fn a_picture_above_the_limit_stays_still() {
    // The screen of the file, which its frames are drawn on.
    let sized = |width: u16, height: u16| {
        let mut file = gif(2, (4, 2), 50);
        file[6..8].copy_from_slice(&width.to_le_bytes());
        file[8..10].copy_from_slice(&height.to_le_bytes());
        wallpaper_of(&file, "")
    };
    let large = sized(2560, 1441);
    assert!(large.animation.is_none());
    assert_eq!(large.image.size(0).height.0, 1080, "its still picture shows");
    let largest = sized(2560, 1440);
    assert_eq!(largest.animation.unwrap().size, (1920, 1080));
}

fn root(app: &mut TestAppContext) -> (Entity<Root>, &mut VisualTestContext) {
    let (requests, _queue) = crate::net::request_channel();
    let (updates, _) = tokio::sync::mpsc::unbounded_channel();
    let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));
    root.update(cx, |root, cx| {
        root.stores.dispatch(
            "READY",
            &serde_json::json!({
                "session_id": "s1", "user": {"id": "1", "username": "me"}, "users": [],
                "private_channels": [], "guilds": []
            }),
        );
        root.ready = true;
        cx.notify();
    });
    (root, cx)
}

struct Shown {
    status: String,
    in_place: u64,
    redrawn: u64,
    pictures: usize,
    frame: bool,
}

fn look(cx: &mut VisualTestContext, root: &Entity<Root>) -> Shown {
    cx.update(|window, cx| {
        let root = root.read(cx);
        Shown {
            status: root.wallpaper_status(),
            in_place: root.wallpaper.in_place,
            redrawn: root.wallpaper.redrawn,
            pictures: window.atlas_images().count,
            frame: themes::backdrop_image(theme()).is_some_and(|b| b.image.is_transient()),
        }
    })
}

/// Lets the window run, the decoder beside it, until `done` holds.
fn run_until(
    cx: &mut VisualTestContext,
    root: &Entity<Root>,
    what: &str,
    done: impl Fn(&Shown) -> bool,
) -> Shown {
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        run_for(cx, Duration::from_millis(10));
        let shown = look(cx, root);
        if done(&shown) {
            return shown;
        }
        assert!(Instant::now() < until, "{what}: {}", shown.status);
    }
}

fn run_for(cx: &mut VisualTestContext, time: Duration) {
    let until = Instant::now() + time;
    while Instant::now() < until {
        std::thread::sleep(Duration::from_millis(5));
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
    }
}

#[test]
fn it_plays_in_place_while_the_window_is_used_and_is_still_when_it_should_be() {
    std::thread::Builder::new()
        .stack_size(128 << 20)
        .spawn(|| {
            // Larger than the window, where a still picture gets a copy scaled down.
            let _theme = themes::TestQuickCssGuard::install(&css(&gif(4, (1600, 900), 40), ""));
            let _ = themes::take_pending_fetches(theme());
            let mut app = TestAppContext::single();
            let (root, cx) = root(&mut app);
            let window = cx.window_handle();
            cx.simulate_window_resize(window, gpui::size(gpui::px(900.), gpui::px(600.)));
            cx.update(|window, _| window.activate_window());
            cx.run_until_parked();

            let first = run_until(cx, &root, "it plays", |shown| shown.in_place > 3);
            assert!(first.frame);
            let later = run_until(cx, &root, "it goes on", |shown| {
                shown.in_place > first.in_place + 10
            });
            assert_eq!(later.redrawn, 1, "only the first frame draws the window");
            assert!(later.pictures <= first.pictures, "no texture is left behind");

            // Without the focus nothing is decoded and the frame on show stays.
            cx.deactivate_window();
            let rested = look(cx, &root);
            assert!(rested.status.starts_with("state=resting"), "{}", rested.status);
            run_for(cx, Duration::from_millis(200));
            let decoded = look(cx, &root);
            assert_eq!(decoded.in_place, rested.in_place);
            run_for(cx, Duration::from_millis(200));
            let after = look(cx, &root);
            assert_eq!(after.status, decoded.status);
            assert!(after.frame);
            root.update(cx, |root, _| {
                root.wallpaper.release_rested(Instant::now());
                assert!(root.wallpaper_status().contains("decoder=true"));
                root.wallpaper.release_rested(Instant::now() + REST);
                assert!(root.wallpaper_status().contains("decoder=false"));
            });

            cx.update(|window, _| window.activate_window());
            run_until(cx, &root, "it plays again", |shown| {
                shown.in_place > after.in_place + 3
            });

            // The setting for playing GIFs, then reduced motion: the still picture, and no player left.
            root.update(cx, |root, cx| {
                root.setting_choices.insert("animate_gifs", Choice::On(false));
                cx.notify();
            });
            run_until(cx, &root, "GIFs off", |shown| {
                shown.status.starts_with("state=still") && !shown.frame
            });
            root.update(cx, |root, cx| {
                root.setting_choices.insert("animate_gifs", Choice::On(true));
                cx.notify();
            });
            run_until(cx, &root, "GIFs on", |shown| shown.frame);
            motion::force_reduced(Some(true));
            root.update(cx, |_, cx| cx.notify());
            run_until(cx, &root, "reduced motion", |shown| {
                shown.status.starts_with("state=still") && !shown.frame
            });
            let still = look(cx, &root);
            run_for(cx, Duration::from_millis(200));
            assert_eq!(look(cx, &root).redrawn, still.redrawn);
            motion::force_reduced(None);
        })
        .unwrap()
        .join()
        .unwrap();
}
