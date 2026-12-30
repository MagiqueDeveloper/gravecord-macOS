//! The colours of code are read on another thread. The first text of a language compiles the rules of its grammar, which
//! takes some 50 ms however short it is, and 50 KB of a file take as long again. A draw waits a few milliseconds for the
//! colours, which is all that a short text of a known language needs; after that the text is plain until they are there.

use super::regions;
use dc_markdown::highlight::{Code, Token, highlight, highlight_ready, keep};
use gpui::{AnyElement, App, EntityId, Window, canvas, prelude::*};
use std::{
    cell::RefCell,
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
    rc::Rc,
    sync::mpsc::{Receiver, TryRecvError, sync_channel},
    time::Duration,
};

/// The colours of each line, as pairs of a length in bytes and what it is.
pub(super) type Lines = Vec<Vec<(usize, Token)>>;

/// How long a draw waits for a text, unless another one is being read already.
const WAIT: Duration = Duration::from_millis(4);

/// A text that is being read.
struct Reading {
    /// Where its colours arrive, until a [`waiter`] was drawn.
    lines: Option<Receiver<Lines>>,
    /// The views that show it without them.
    views: Vec<EntityId>,
}

thread_local! {
    static READING: RefCell<HashMap<u64, Reading>> = RefCell::new(HashMap::new());
}

/// The colours of `text`, if they are there within [`WAIT`]. `key` names the text: while it is being read it is not
/// read again.
pub(super) fn read(key: u64, language: Option<&str>, text: &str) -> Option<Lines> {
    read_within(WAIT, key, language, text)
}

fn read_within(wait: Duration, key: u64, language: Option<&str>, text: &str) -> Option<Lines> {
    READING.with_borrow_mut(|reading| {
        // What was read for a text that is not shown any more is dropped.
        reading.retain(|other, of| {
            *other == key
                || of
                    .lines
                    .as_ref()
                    .is_none_or(|lines| lines.try_recv() == Err(TryRecvError::Empty))
        });
        if let Some(of) = reading.get(&key) {
            let lines = of.lines.as_ref()?.try_recv().ok()?;
            reading.remove(&key);
            return Some(lines);
        }
        let (done, lines) = sync_channel(1);
        let job = {
            let (language, text) = (language.map(str::to_owned), text.to_owned());
            move || {
                let _ = done.send(highlight(language.as_deref(), &text));
            }
        };
        let thread = std::thread::Builder::new().name("code-colors".to_owned());
        if thread.spawn(job).is_err() {
            return Some(highlight(language, text));
        }
        if reading.is_empty()
            && let Ok(lines) = lines.recv_timeout(wait)
        {
            return Some(lines);
        }
        let (lines, views) = (Some(lines), Vec::new());
        reading.insert(key, Reading { lines, views });
        None
    })
}

/// Has `keep` take the colours of the text `key` once they are there, and redraws the view being laid out now, which
/// shows it without them.
pub(super) fn wait(key: u64, keep: impl FnOnce(Lines) + 'static, window: &Window, cx: &mut App) {
    let view = window.current_view();
    let lines = READING.with_borrow_mut(|reading| {
        let of = reading.get_mut(&key)?;
        if !of.views.contains(&view) {
            of.views.push(view);
        }
        of.lines.take()
    });
    let Some(lines) = lines else {
        return;
    };
    let read = cx.background_executor().spawn(async move { lines.recv() });
    cx.spawn(async move |cx| {
        let read = read.await;
        let of = READING.with_borrow_mut(|reading| reading.remove(&key));
        if let (Ok(lines), Some(of)) = (read, of) {
            keep(lines);
            cx.update(|cx| regions::wake_changed(cx, &of.views));
        }
    })
    .detach();
}

/// An element without a size that [`wait`]s, to be drawn beside a text without colours. None when `key` is not being
/// read.
pub(super) fn waiter(key: u64, keep: impl FnOnce(Lines) + 'static) -> Option<AnyElement> {
    READING
        .with_borrow(|reading| reading.contains_key(&key))
        .then(|| {
            canvas(
                move |_, window, cx| wait(key, keep, window, cx),
                |_, (), _, _| {},
            )
            .absolute()
            .size_0()
            .into_any_element()
        })
}

fn block_key(language: Option<&str>, text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    ("block", language, text).hash(&mut hasher);
    hasher.finish()
}

/// A code block with its colours, or none while they are being read.
pub(super) fn block(language: Option<&str>, text: &str) -> Option<Rc<Code>> {
    highlight_ready(language, text).or_else(|| {
        let lines = read(block_key(language, text), language, text)?;
        Some(keep(language, text, Code::Lines(lines)))
    })
}

/// The [`waiter`] of a code block that [`block`] has no colours for.
pub(super) fn block_waiter(language: Option<&str>, text: &str) -> Option<AnyElement> {
    if READING.with_borrow(HashMap::is_empty) {
        return None;
    }
    let key = block_key(language, text);
    let (language, text) = (language.map(str::to_owned), text.to_owned());
    waiter(key, move |lines| {
        keep(language.as_deref(), &text, Code::Lines(lines));
    })
}

#[cfg(all(test, feature = "capture"))]
mod tests {
    use super::*;
    use gpui::{Context, Render, div};

    /// Shows a text that takes a while to read, and counts how often it was drawn without and with its colours.
    struct Shown {
        text: String,
        plain: usize,
        colored: usize,
        colors: Rc<RefCell<Vec<Lines>>>,
    }

    impl Render for Shown {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let colors = self.colors.clone();
            let missing = colors.borrow().is_empty();
            if missing
                && let Some(lines) = read_within(Duration::ZERO, 1, Some("rust"), &self.text)
            {
                colors.borrow_mut().push(lines);
            }
            let there = !colors.borrow().is_empty();
            *(if there {
                &mut self.colored
            } else {
                &mut self.plain
            }) += 1;
            let keep = move |lines| colors.borrow_mut().push(lines);
            div().children(waiter(1, keep))
        }
    }

    #[gpui::test]
    fn a_text_is_plain_until_its_colours_were_read_once(cx: &mut gpui::TestAppContext) {
        let text = "fn main() { println!(\"{}\", 1 + 2); }\n".repeat(200);
        let colors = Rc::new(RefCell::new(Vec::new()));
        let (shown, cx) = cx.add_window_view(|_, _| Shown {
            text: text.clone(),
            plain: 0,
            colored: 0,
            colors: colors.clone(),
        });
        // More frames while it is being read do not read it again.
        shown.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        shown.read_with(cx, |shown, _| {
            assert!(shown.plain > 0 && shown.colored > 0);
        });
        assert_eq!(*colors.borrow(), [highlight(Some("rust"), &text)]);
        READING.with_borrow(|reading| assert!(reading.is_empty()));
    }

    #[test]
    fn a_text_read_in_time_is_never_plain() {
        let code = "let a = 1;";
        let lines = read_within(Duration::from_secs(60), 2, Some("rust"), code);
        assert_eq!(lines, Some(highlight(Some("rust"), code)));
        READING.with_borrow(|reading| assert!(reading.is_empty()));
    }
}
