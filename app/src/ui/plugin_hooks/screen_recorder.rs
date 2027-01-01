//! ScreenRecorder (Equicord `src/equicordplugins/screenRecorder.equibop`, GPL-3.0-or-later):
//! adds Start/Stop Recording to the composer "+" menu, captures the chosen screen/window and system audio
//! via `dc_media::screen::Worker`, muxes an MP4, and attaches it to the active channel composer.

use super::super::{Root, color, modal};
use crate::plugins::State;
use crate::plugins::screen_recorder::{RecordingCollector, recordings_dir};
use dc_media::screen::{Resolution, Settings as ScreenSettings, Source};
use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, prelude::*, px,
};
use std::cell::RefCell;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

const ID: &str = "ScreenRecorder";

struct Picker {
    request: Arc<AtomicBool>,
    starting: bool,
    include_audio: bool,
    loading: bool,
    sources: Vec<Source>,
    error: Option<String>,
}

impl Picker {
    fn new() -> Self {
        Self {
            request: Arc::default(),
            starting: false,
            include_audio: true,
            loading: true,
            sources: Vec::new(),
            error: None,
        }
    }

    fn begin(&mut self) -> Option<Arc<AtomicBool>> {
        if self.starting || self.loading {
            return None;
        }
        self.starting = true;
        self.error = None;
        self.request = Arc::default();
        Some(Arc::clone(&self.request))
    }

    fn accepts(&mut self, request: &Arc<AtomicBool>) -> bool {
        if !self.starting || !Arc::ptr_eq(&self.request, request) {
            return false;
        }
        self.starting = false;
        true
    }
}

impl Drop for Picker {
    fn drop(&mut self) {
        if self.starting {
            self.request.store(true, Ordering::Release);
        }
    }
}

#[derive(Clone, Copy)]
struct Destination {
    user: Option<dc_state::Id>,
    channel: Option<dc_state::Id>,
    guild: Option<dc_state::Id>,
}

struct ActiveRecording {
    worker: dc_media::screen::Worker,
    stop: Arc<AtomicBool>,
    destination: Destination,
    collector: RecordingCollector,
}

impl ActiveRecording {
    /// Runs away from GPUI. An abandoned picker must not accumulate any more audio or video.
    fn open(
        settings: ScreenSettings,
        stop: Arc<AtomicBool>,
        destination: Destination,
    ) -> dc_media::Result<Self> {
        let collector = RecordingCollector::new(settings.audio);
        let video_cb = {
            let stop = Arc::clone(&stop);
            let collector = collector.clone();
            move |frame| {
                if !stop.load(Ordering::Acquire) {
                    collector.push_video(frame);
                }
            }
        };
        let audio_cb = {
            let stop = Arc::clone(&stop);
            let collector = collector.clone();
            move |chunk: dc_media::screen::AudioChunk| {
                if !stop.load(Ordering::Acquire) {
                    collector.push_audio(&chunk.samples);
                }
            }
        };
        #[cfg(any(windows, target_os = "linux"))]
        let opened = dc_media::screen::Worker::start_until(
            settings,
            settings.bitrate,
            Arc::clone(&stop),
            video_cb,
            audio_cb,
        );
        #[cfg(not(any(windows, target_os = "linux")))]
        let opened = dc_media::screen::Worker::start(settings, video_cb, audio_cb);
        opened.map(|worker| Self {
            worker,
            stop,
            destination,
            collector,
        })
    }
}

#[derive(Default)]
struct RecorderUi {
    picker: Option<Picker>,
    active: Option<ActiveRecording>,
}

thread_local! {
    static RECORDER: RefCell<RecorderUi> = RefCell::new(RecorderUi::default());
}

pub(super) fn is_open() -> bool {
    RECORDER.with_borrow(|recorder| recorder.picker.is_some())
}

pub(super) fn close() {
    RECORDER.with_borrow_mut(|recorder| recorder.picker = None);
}

fn on_in(state: &State) -> bool {
    state.is_on(ID)
}

fn on() -> bool {
    !crate::plugins::bypassed() && crate::plugins::with(on_in)
}

pub(super) fn plus_label_in(state: &State, recording: bool) -> Option<&'static str> {
    if !on_in(state) {
        return None;
    }
    Some(if recording {
        dc_intl::t("word.stop-recording")
    } else {
        dc_intl::tr("Start Recording")
    })
}

impl Root {
    /// Label rendered in the composer "+" attach menu, or `None` while off.
    pub(in crate::ui) fn screen_recorder_plus_label(&self) -> Option<&'static str> {
        if !on() {
            return None;
        }
        let recording = RECORDER.with(|r| r.borrow().active.is_some());
        crate::plugins::with(|state| plus_label_in(state, recording))
    }

    fn screen_recorder_finish(
        &mut self,
        rec: ActiveRecording,
        toast: &str,
        cx: &mut Context<Self>,
    ) {
        // Stop accepting packets immediately. Closing WGC and draining
        // the encoder can take seconds, so join on the finalizer thread.
        rec.stop.store(true, Ordering::Release);
        let destination = rec.destination;
        let toast = toast.to_owned();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    drop(rec.worker);
                    rec.collector.finish(&recordings_dir())
                })
                .await;
            let _ = this.update(cx, |root, cx| match res {
                Ok(path) => {
                    root.sync_channel_attachments();
                    if destination.user != root.stores.current_user.as_ref().map(|user| user.id) {
                        return;
                    }
                    if destination.channel == root.channel {
                        root.attach_files(vec![path], cx);
                    } else if let Some(channel) = destination.channel {
                        root.attach_files_for_inactive_channel(
                            channel,
                            destination.guild,
                            vec![path],
                            cx,
                        );
                    } else {
                        return;
                    }
                    root.put_app_toast(toast, true, cx);
                }
                Err(err) => {
                    root.put_app_toast(err, false, cx);
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn screen_recorder_check_finished(
        &mut self,
        expected: &Arc<AtomicBool>,
        cx: &mut Context<Self>,
    ) -> bool {
        let finished = RECORDER.with(|r| {
            let mut st = r.borrow_mut();
            let rec = st.active.as_ref()?;
            if !Arc::ptr_eq(&rec.stop, expected) {
                return None;
            }
            if rec.worker.finished()
                || !on()
                || rec.destination.user != self.stores.current_user.as_ref().map(|u| u.id)
            {
                st.active.take()
            } else {
                None
            }
        });
        if let Some(rec) = finished {
            let toast = rec.worker.error().map_or_else(
                || dc_intl::tr("Screen recording attached to composer.").to_owned(),
                |err| dc_intl::msg!("plugin.screen-recorder.screen-recording-attached-to-composer-2", err = err),
            );
            self.screen_recorder_finish(rec, &toast, cx);
            return false;
        }
        RECORDER.with(|r| {
            r.borrow()
                .active
                .as_ref()
                .is_some_and(|r| Arc::ptr_eq(&r.stop, expected))
        })
    }

    pub(in crate::ui) fn screen_recorder_plus_clicked(&mut self, cx: &mut Context<Self>) {
        if !on() {
            return;
        }
        crate::plugins::note(ID);
        let active = RECORDER.with(|r| r.borrow_mut().active.take());
        if let Some(rec) = active {
            self.screen_recorder_finish(rec, dc_intl::tr("Screen recording attached to composer."), cx);
            return;
        }

        let picker = Picker::new();
        let list_request = Arc::clone(&picker.request);
        RECORDER.with(|r| r.borrow_mut().picker = Some(picker));
        cx.spawn(async move |this, cx| {
            let sources = cx
                .background_executor()
                .spawn(async move {
                    if cfg!(feature = "capture") {
                        Vec::new()
                    } else {
                        dc_media::screen::sources().unwrap_or_default()
                    }
                })
                .await;
            let _ = this.update(cx, |_, cx| {
                RECORDER.with(|r| {
                    if let Some(picker) = r.borrow_mut().picker.as_mut()
                        && Arc::ptr_eq(&picker.request, &list_request)
                    {
                        picker.loading = false;
                        picker.sources = sources;
                    }
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn screen_recorder_start_source(
        &mut self,
        source: Source,
        include_audio: bool,
        cx: &mut Context<Self>,
    ) {
        if !on() || cfg!(feature = "capture") {
            return;
        }
        let Some(settings) =
            ScreenSettings::unlocked(&source, Resolution::Source, 60, true, include_audio)
                .or_else(|| {
                    ScreenSettings::unlocked(&source, Resolution::P1080, 60, true, include_audio)
                })
                .or_else(|| {
                    ScreenSettings::new(&source, Resolution::P720, 30, true, include_audio)
                })
        else {
            RECORDER.with(|r| {
                if let Some(picker) = r.borrow_mut().picker.as_mut() {
                    picker.error = Some(dc_intl::tr("This source cannot be recorded.").to_owned());
                }
            });
            cx.notify();
            return;
        };

        let Some(stop) = RECORDER.with(|r| r.borrow_mut().picker.as_mut().and_then(Picker::begin))
        else {
            return;
        };
        let destination = Destination {
            channel: self.channel,
            guild: self.guild,
            user: self.stores.current_user.as_ref().map(|u| u.id),
        };
        let request = Arc::clone(&stop);
        cx.spawn(async move |this, cx| {
            let mut result = Some(
                cx.background_executor()
                    .spawn(async move { ActiveRecording::open(settings, stop, destination) })
                    .await,
            );
            let running = this
                .update(cx, |root, cx| {
                    let started = RECORDER.with(|r| {
                        let mut st = r.borrow_mut();
                        let Some(picker) = st.picker.as_mut() else {
                            return false;
                        };
                        if !picker.accepts(&request) {
                            return false;
                        }
                        if !on()
                            || destination.user != root.stores.current_user.as_ref().map(|u| u.id)
                        {
                            st.picker = None;
                            return false;
                        }
                        match result.take() {
                            Some(Ok(rec)) => {
                                st.picker = None;
                                st.active = Some(rec);
                                true
                            }
                            Some(Err(err)) => {
                                picker.error = Some(dc_intl::msg!("plugin.screen-recorder.could-not-start-recording", err = err));
                                false
                            }
                            None => false,
                        }
                    });
                    if started {
                        root.put_app_toast(
                            dc_intl::tr("Recording started. Use + → Stop Recording when finished.").to_owned(),
                            true,
                            cx,
                        );
                    }
                    cx.notify();
                    started
                })
                .unwrap_or(false);
            if let Some(Ok(rec)) = result {
                rec.stop.store(true, Ordering::Release);
                cx.background_executor()
                    .spawn(async move {
                        drop(rec);
                    })
                    .await;
                return;
            }
            if !running {
                return;
            }
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(250))
                    .await;
                match this.update(cx, |root, cx| {
                    root.screen_recorder_check_finished(&request, cx)
                }) {
                    Ok(true) => {}
                    Ok(false) => break,
                    Err(_) => {
                        request.store(true, Ordering::Release);
                        break;
                    }
                }
            }
        })
        .detach();
        cx.notify();
    }

    pub(in crate::ui) fn screen_recorder_dialog(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (include_audio, loading, starting, sources, error) = RECORDER.with(|r| {
            let st = r.borrow();
            let picker = st.picker.as_ref()?;
            Some((
                picker.include_audio,
                picker.loading,
                picker.starting,
                picker.sources.clone(),
                picker.error.clone(),
            ))
        })?;

        let mut list = div().flex().flex_col().gap(px(6.));
        if starting {
            list = list.child(
                div()
                    .text_size(px(14.))
                    .text_color(color("--text-muted"))
                    .child(dc_intl::tr("Starting recording…")),
            );
        } else if loading {
            list = list.child(
                div()
                    .text_size(px(14.))
                    .text_color(color("--text-muted"))
                    .child(dc_intl::tr("Finding screens and windows...")),
            );
        } else if sources.is_empty() {
            list = list.child(
                div()
                    .text_size(px(14.))
                    .text_color(color("--text-muted"))
                    .child(dc_intl::tr("No capture sources available.")),
            );
        } else {
            for (idx, source) in sources.into_iter().enumerate() {
                let label = source.name.clone();
                list = list.child(
                    div()
                        .id(SharedString::from(format!("screen-rec-src-{idx}")))
                        .px(px(12.))
                        .py(px(8.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(color("--border-subtle"))
                        .bg(color("--background-surface-high"))
                        .hover(|s| s.bg(color("--background-mod-subtle")))
                        .cursor_pointer()
                        .text_size(px(14.))
                        .text_color(color("--text-strong"))
                        .child(label)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.screen_recorder_start_source(source.clone(), include_audio, cx);
                        })),
                );
            }
        }

        let content = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .when(!starting, |body| {
                body.child(
                    div()
                        .id("screen-rec-audio-toggle")
                        .px(px(10.))
                        .py(px(8.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(color("--border-subtle"))
                        .bg(color("--background-surface-high"))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(14.))
                                .font_weight(FontWeight(500.))
                                .text_color(color("--text-strong"))
                                .child(dc_intl::tr("Include system audio")),
                        )
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(FontWeight(600.))
                                .text_color(color(if include_audio {
                                    "--status-positive"
                                } else {
                                    "--text-muted"
                                }))
                                .child(if include_audio { dc_intl::tr("On") } else { dc_intl::t("nrUzFL") }),
                        )
                        .on_click(cx.listener(|_, _, _, cx| {
                            RECORDER.with(|r| {
                                if let Some(p) = r.borrow_mut().picker.as_mut()
                                    && !p.starting
                                {
                                    p.include_audio = !p.include_audio;
                                }
                            });
                            cx.notify();
                        })),
                )
            })
            .when_some(error, |this, err| {
                this.child(
                    div()
                        .text_size(px(13.))
                        .text_color(color("--text-feedback-critical"))
                        .child(err),
                )
            })
            .child(list);

        Some(modal::render(
            modal::Spec {
                id: "screen-recorder-modal",
                title: dc_intl::tr("Screen Recording").into(),
                subtitle: Some(
                    div()
                        .child(dc_intl::tr("Choose a screen or window to record to MP4."))
                        .into_any_element(),
                ),
                body: Some(content.into_any_element()),
                buttons: vec![modal::button(
                    "screen-recorder-cancel",
                    dc_intl::tr("Cancel"),
                    modal::Tone::Secondary,
                    |_, _, cx| {
                        RECORDER.with(|r| r.borrow_mut().picker = None);
                        cx.notify();
                    },
                )],
                close: Box::new(|_, _, cx| {
                    RECORDER.with(|r| r.borrow_mut().picker = None);
                    cx.notify();
                }),
            },
            cx,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_a_picker_cancels_its_own_open_but_accepting_does_not_stop_the_worker() {
        let mut first = Picker::new();
        assert!(first.begin().is_none());
        first.loading = false;
        let a = first.begin().unwrap();
        assert!(first.begin().is_none());
        drop(first);
        assert!(a.load(Ordering::Acquire));
        let mut second = Picker::new();
        second.loading = false;
        let b = second.begin().unwrap();
        assert!(!second.accepts(&a));
        assert!(second.accepts(&b));
        assert!(!second.accepts(&b));
        drop(second);
        assert!(!b.load(Ordering::Acquire));
    }

    #[test]
    fn plus_label_toggles_between_start_and_stop_only_while_on() {
        let off = State::default();
        assert_eq!(plus_label_in(&off, false), None);
        assert_eq!(plus_label_in(&off, true), None);

        let mut on = State::default();
        on.set_enabled(ID, true);
        assert_eq!(plus_label_in(&on, false), Some("Start Recording"));
        assert_eq!(plus_label_in(&on, true), Some("Stop Recording"));
    }
}
