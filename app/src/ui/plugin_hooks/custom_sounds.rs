//! CustomSounds (`src/equicordplugins/customSounds/index.tsx`, GPL-3.0-or-later):
//! soundpack & per-sound local audio file overrides wired into `app/src/sounds.rs`.

use super::super::{Root, color, editor_style};
use crate::editor::{Editor, EditorEvent};
use crate::plugins::State;
use crate::plugins::custom_sounds::{
    CustomSoundsData, ResolvedOverride, SOUND_CATALOG, SoundOverride, resolve_override,
};
use gpui::{
    AnyElement, Context, Entity, FontWeight, IntoElement, ParentElement, PathPromptOptions,
    SharedString, StatefulInteractiveElement, Styled, Subscription, div, prelude::*, px,
};
use std::cell::RefCell;
use std::sync::{Mutex, PoisonError};

const ID: &str = "CustomSounds";
const STORAGE_KEY: &str = "plugin-custom-sounds";

#[derive(Default)]
struct CardUi {
    search: Option<Entity<Editor>>,
    _sub: Option<Subscription>,
    /// Where the list of sounds is scrolled to. Kept here, it outlives the card: the plugins page draws only the cards
    /// on screen and forgets what the others had.
    scroll: gpui::ScrollHandle,
}

/// The chosen files, one copy for the process: a sound can be started away from the window's thread, and a copy of its
/// own would keep the files that were chosen when it was first read.
static DATA: Mutex<Option<CustomSoundsData>> = Mutex::new(None);

thread_local! {
    static CARD: RefCell<CardUi> = RefCell::new(CardUi::default());
}

const AUDIO_FILTERS: &[super::super::native_dialog::FileFilter] = &[
    super::super::native_dialog::FileFilter {
        name: "Audio files",
        spec: "*.mp3;*.wav;*.ogg;*.flac",
    },
    super::super::native_dialog::FileFilter {
        name: "All files",
        spec: "*.*",
    },
];

fn read_pack(state: &State) -> Option<String> {
    if !state.is_on(ID) {
        return None;
    }
    Some(
        state
            .value(ID, "soundpack")
            .as_str()
            .unwrap_or("")
            .to_owned(),
    )
}

fn ensure_data<R>(f: impl FnOnce(&mut CustomSoundsData) -> R) -> R {
    let mut slot = DATA.lock().unwrap_or_else(PoisonError::into_inner);
    f(slot.get_or_insert_with(|| {
        crate::storage::get(STORAGE_KEY)
            .and_then(|v| serde_json::from_value::<CustomSoundsData>(v).ok())
            .unwrap_or_default()
    }))
}

fn save_data(data: &CustomSoundsData) {
    if let Ok(val) = serde_json::to_value(data) {
        crate::storage::set(STORAGE_KEY, val);
    }
}

pub(crate) fn resolve_for_playback(sound: &str) -> Option<ResolvedOverride> {
    if crate::plugins::bypassed() {
        return None;
    }
    let pack = crate::plugins::with(read_pack)?;
    ensure_data(|data| resolve_override(&pack, sound, data))
}

impl Root {
    fn pick_custom_sound_file(&mut self, sound_id: String, cx: &mut Context<Self>) {
        let chosen = super::super::native_dialog::open_paths(
            PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: Some(dc_intl::tr("Select Custom Sound").into()),
            },
            AUDIO_FILTERS,
            cx,
        );
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let path_str = path.to_string_lossy().into_owned();
            let _ = this.update(cx, |_, cx| {
                ensure_data(|data| {
                    let entry = data.overrides.entry(sound_id).or_default();
                    entry.enabled = true;
                    entry.selected_sound = "custom".to_owned();
                    entry.file_path = path_str;
                    save_data(data);
                });
                cx.notify();
            });
        })
        .detach();
    }

    pub(in crate::ui) fn custom_sounds_settings(&self, cx: &mut Context<Self>) -> AnyElement {
        let search_ed = CARD.with(|cell| {
            let mut card = cell.borrow_mut();
            if let Some(ed) = card.search.as_ref() {
                return ed.clone();
            }
            let ed = cx.new(|cx| {
                let mut e = Editor::new(editor_style(), cx);
                e.set_keeps_text(true);
                e.set_single_line(true);
                e.set_placeholder(dc_intl::tr("Filter UI sounds by name...").to_owned());
                e
            });
            let sub = cx.subscribe(&ed, |_, _, event: &EditorEvent, cx| {
                if matches!(event, EditorEvent::Edited | EditorEvent::Submit(_)) {
                    cx.notify();
                }
            });
            card._sub = Some(sub);
            card.search = Some(ed.clone());
            ed
        });
        let scroll = CARD.with(|cell| cell.borrow().scroll.clone());
        let query = search_ed.read(cx).text().trim().to_lowercase();
        let shown_query = dc_intl::lowercase(search_ed.read(cx).text().trim());
        let rows: Vec<_> = ensure_data(|data| {
            SOUND_CATALOG
                .iter()
                .filter(|entry| {
                    query.is_empty()
                        || entry.name.to_lowercase().contains(&query)
                        || dc_intl::lowercase(dc_intl::tr(entry.name)).contains(&shown_query)
                        || entry.id.to_lowercase().contains(&query)
                })
                .map(|entry| {
                    let ov = data.overrides.get(entry.id).cloned().unwrap_or_default();
                    (entry.id, entry.name, ov)
                })
                .collect()
        });

        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .px(px(10.))
                            .py(px(6.))
                            .rounded(px(6.))
                            .bg(color("--input-background-default"))
                            .border_1()
                            .border_color(color("--input-border-default"))
                            .child(search_ed),
                    )
                    .child(
                        super::action_chip("custom-sounds-reset-all", dc_intl::tr("Reset All"), false, false)
                            .on_click(cx.listener(|_, _, _, cx| {
                                ensure_data(|data| {
                                    data.overrides.clear();
                                    save_data(data);
                                });
                                cx.notify();
                            })),
                    ),
            )
            .child(div().relative().child(
                div()
                    .id("custom-sounds-scroll")
                    .debug_selector(|| "custom-sounds-scroll".into())
                    .max_h(px(260.))
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    // The scroll bar's gutter.
                    .pr(px(16.))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .children(rows.into_iter().map(|(sid, sname, ov)| {
                        let sid_toggle = sid.to_owned();
                        let sid_pick = sid.to_owned();
                        let sid_preview = sid.to_owned();
                        let sid_vol_down = sid.to_owned();
                        let sid_vol_up = sid.to_owned();
                        let file_label = if ov.file_path.is_empty() {
                            dc_intl::tr("Discord default").to_owned()
                        } else {
                            std::path::Path::new(&ov.file_path)
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or(dc_intl::tr("Custom file"))
                                .to_owned()
                        };
                        div()
                            .id(SharedString::from(format!("custom-sound-row-{sid}")))
                            .p(px(8.))
                            .rounded(px(6.))
                            .bg(crate::ui::settings::client_theme::solid("--background-base-lower"))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .font_weight(FontWeight(600.))
                                            .text_color(color("--text-strong"))
                                            .truncate()
                                            .child(dc_intl::tr(sname)),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(color("--text-muted"))
                                            .truncate()
                                            .child(format!(
                                                "{sid} \u{2022} {file_label} ({})",
                                                dc_intl::percent(ov.volume.into())
                                            )),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .child(
                                        super::action_chip(
                                            SharedString::from(format!("cs-tog-{sid}")),
                                            if ov.enabled { dc_intl::tr("On") } else { dc_intl::t("nrUzFL") },
                                            ov.enabled,
                                            false,
                                        )
                                        .debug_selector(|| format!("cs-tog-{sid}"))
                                        .on_click(
                                            cx.listener(move |_, _, _, cx| {
                                                ensure_data(|data| {
                                                    let e = data
                                                        .overrides
                                                        .entry(sid_toggle.clone())
                                                        .or_default();
                                                    e.enabled = !e.enabled;
                                                    save_data(data);
                                                });
                                                cx.notify();
                                            }),
                                        ),
                                    )
                                    .child(
                                        super::action_chip(
                                            SharedString::from(format!("cs-pick-{sid}")),
                                            dc_intl::tr("File"),
                                            false,
                                            false,
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.pick_custom_sound_file(sid_pick.clone(), cx);
                                            }),
                                        ),
                                    )
                                    .child(
                                        super::action_chip(
                                            SharedString::from(format!("cs-vdown-{sid}")),
                                            "-",
                                            false,
                                            false,
                                        )
                                        .on_click(
                                            cx.listener(move |_, _, _, cx| {
                                                ensure_data(|data| {
                                                    let e = data
                                                        .overrides
                                                        .entry(sid_vol_down.clone())
                                                        .or_insert_with(SoundOverride::default);
                                                    e.volume = (e.volume - 10.0).clamp(0.0, 200.0);
                                                    save_data(data);
                                                });
                                                cx.notify();
                                            }),
                                        ),
                                    )
                                    .child(
                                        super::action_chip(
                                            SharedString::from(format!("cs-vup-{sid}")),
                                            "+",
                                            false,
                                            false,
                                        )
                                        .on_click(
                                            cx.listener(move |_, _, _, cx| {
                                                ensure_data(|data| {
                                                    let e = data
                                                        .overrides
                                                        .entry(sid_vol_up.clone())
                                                        .or_insert_with(SoundOverride::default);
                                                    e.volume = (e.volume + 10.0).clamp(0.0, 200.0);
                                                    save_data(data);
                                                });
                                                cx.notify();
                                            }),
                                        ),
                                    )
                                    .child(
                                        super::action_chip(
                                            SharedString::from(format!("cs-play-{sid}")),
                                            dc_intl::t("word.play-sound"),
                                            true,
                                            false,
                                        )
                                        .on_click(
                                            cx.listener(move |_, _, _, _| {
                                                crate::sounds::preview(&sid_preview);
                                            }),
                                        ),
                                    ),
                            )
                    })),
            )
            .child(crate::ui::settings::auto_scrollbar(scroll)))
            .into_any_element()
    }
}

#[cfg(all(test, feature = "capture"))]
mod window_tests {
    use super::{Root, ensure_data};
    use gpui::{AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, Window, div};
    use gpui::{Modifiers, ScrollDelta, ScrollEvent, point, px};

    /// The plugin's section, while its card is on screen.
    struct Card(Entity<Root>, bool);

    impl Render for Card {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let section = self
                .1
                .then(|| self.0.update(cx, |root, cx| root.custom_sounds_settings(cx)));
            div().w(px(600.)).children(section)
        }
    }

    #[gpui::test]
    fn the_list_stays_where_it_was_scrolled_to(cx: &mut gpui::TestAppContext) {
        const ROW: &str = "cs-tog-call_ringing";
        const SOUND: &str = "call_ringing";
        let (requests, _queue) = crate::net::request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let (card, cx) = cx.add_window_view(|_, cx| {
            Card(cx.new(|cx| Root::new(requests, updates, cx)), true)
        });
        cx.run_until_parked();
        let list = cx.debug_bounds("custom-sounds-scroll").expect("the list");
        assert_eq!(list.size.height, px(260.));
        let first = cx.debug_bounds(ROW).expect("the switch");
        cx.simulate_event(ScrollEvent {
            position: list.center(),
            delta: ScrollDelta::Pixels(point(px(0.), px(-300.))),
            ..Default::default()
        });
        cx.run_until_parked();
        let scrolled = cx.debug_bounds(ROW).expect("the switch");
        assert_eq!(scrolled.top(), first.top() - px(300.));
        assert!(list.contains(&scrolled.center()), "{scrolled:?} in {list:?}");

        let on = || {
            ensure_data(|data| data.overrides.get(SOUND).is_some_and(|known| known.enabled))
        };
        assert!(!on());
        cx.simulate_click(scrolled.center(), Modifiers::none());
        cx.run_until_parked();
        let switched = on();
        ensure_data(|data| data.overrides.remove(SOUND));
        assert!(switched);
        assert_eq!(cx.debug_bounds(ROW).expect("the switch").top(), scrolled.top());

        // The card goes off the page and comes back.
        for shown in [false, true] {
            card.update(cx, |card, cx| {
                card.1 = shown;
                cx.notify();
            });
            cx.run_until_parked();
        }
        assert_eq!(cx.debug_bounds(ROW).expect("the switch").top(), scrolled.top());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_by_default_and_reads_soundpack_setting() {
        let mut state = State::default();
        assert!(read_pack(&state).is_none());
        state.set_enabled(ID, true);
        assert_eq!(read_pack(&state).as_deref(), Some(""));
    }

    #[test]
    fn a_file_chosen_in_the_window_is_heard_from_any_thread() {
        const SOUND: &str = "test-any-thread";
        let known = |sound: &str| ensure_data(|data| data.overrides.contains_key(sound));
        let (chosen, wait) = std::sync::mpsc::channel::<()>();
        let (ready, loaded) = std::sync::mpsc::channel();
        let other = std::thread::spawn(move || {
            // This thread has read the choices before the new one is made.
            ready.send(known(SOUND)).unwrap();
            wait.recv().unwrap();
            known(SOUND)
        });
        assert!(!loaded.recv().unwrap());
        ensure_data(|data| {
            data.overrides
                .insert(SOUND.to_owned(), SoundOverride::default())
        });
        chosen.send(()).unwrap();
        let heard = other.join().unwrap();
        ensure_data(|data| data.overrides.remove(SOUND));
        assert!(heard);
    }
}
