//! A participant's internet goes away in a call and comes back, through the real client code (`dc-voice`) against the
//! simulated voice server.
use dc_callsim::line::Line;
use dc_callsim::server::{Replay, Ticket, VoiceServer};
use dc_voice::reconnect::{Next, Reconnect};
use dc_voice::streams::{Role, StreamJoin, StreamKey};
use dc_voice::{
    Controls, Event, Join, RemoteFrame, StreamControls, StreamEvent, StreamSource, VideoSource,
};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

const ROOM: (u64, u64) = (7100, 7101);
const TONES: [f32; 4] = [450.0, 650.0, 850.0, 1050.0];

struct Person {
    index: usize,
    label: String,
    controls: Controls,
    events: Arc<Mutex<Vec<Event>>>,
    pictures: Arc<Mutex<HashMap<u64, u64>>>,
}

fn user(index: usize) -> u64 {
    5001 + index as u64
}

fn connected(events: &Mutex<Vec<Event>>) -> bool {
    events.lock().unwrap().contains(&Event::Connected)
}

impl Person {
    /// Joins through `line` (or straight) with a tone of its own and the camera on, and connects again after every
    /// end it did not ask for, as `RTCConnection` does.
    fn join(server: &Arc<VoiceServer>, scenario: &str, index: usize, line: Option<&Line>) -> Self {
        let label = format!("{scenario}-{index}");
        let session = format!("session-{label}");
        dc_voice::sim::set_plan(
            &session,
            dc_voice::sim::Plan {
                tone_hz: Some(TONES[index]),
                level: 0.2,
                listen_hz: TONES.to_vec(),
                ..Default::default()
            },
        );
        let token = server.issue(Ticket {
            user: user(index),
            session: session.clone(),
            server_id: ROOM.0,
            channel_id: ROOM.1,
            label: label.clone(),
        });
        let endpoint = line.map_or_else(|| server.endpoint(), Line::endpoint);
        let controls = Controls::new();
        let pictures: Arc<Mutex<HashMap<u64, u64>>> = Arc::default();
        let seen = pictures.clone();
        controls.set_video_sink(Some(Arc::new(move |frame: RemoteFrame| {
            *seen.lock().unwrap().entry(frame.user).or_default() += 1;
        })));
        let events: Arc<Mutex<Vec<Event>>> = Arc::default();
        let (running, record) = (controls.clone(), events.clone());
        let (camera, seen) = (controls.clone(), events.clone());
        tokio::spawn(async move {
            while !connected(&seen) {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            camera.set_camera(Some("sim".to_owned()));
        });
        tokio::spawn(async move {
            let mut reconnect = Reconnect::new();
            let rtc_connection_id = dc_voice::rtc_connection_id();
            loop {
                let join = Join {
                    endpoint: endpoint.clone(),
                    token: token.clone(),
                    session_id: session.clone(),
                    server_id: ROOM.0,
                    channel_id: ROOM.1,
                    user_id: user(index),
                    stage: false,
                    rtc_connection_id: rtc_connection_id.clone(),
                    report_no_route: reconnect.report_no_route(),
                };
                let (task, mut events) = dc_voice::connect(join, &running);
                let mut ended = None;
                while let Some(event) = events.recv().await {
                    match &event {
                        Event::ProtocolSelected => reconnect.routed(),
                        Event::Connected => reconnect.secured(),
                        Event::Disconnected { reason } => ended = Some(reason.clone()),
                        _ => {}
                    }
                    record.lock().unwrap().push(event);
                }
                let _ = task.await;
                let Some(reason) = ended else { return };
                let next = reconnect.after(&reason, &mut rand::rng());
                match next {
                    Next::Retry(delay) => tokio::time::sleep(delay).await,
                    Next::Stop => return,
                }
            }
        });
        Self {
            index,
            label,
            controls,
            events,
            pictures,
        }
    }

    /// What the app was told of its connection and camera.
    fn changes(&self) -> Vec<Event> {
        let events = self.events.lock().unwrap();
        let told = events.iter().filter(|event| {
            matches!(
                event,
                Event::Connected
                    | Event::VideoState { .. }
                    | Event::CameraFailed { .. }
                    | Event::Disconnected { .. }
            )
        });
        told.cloned().collect()
    }

    fn forget(&self) {
        dc_voice::sim::reset_report(&format!("session-{}", self.label));
        self.pictures.lock().unwrap().clear();
    }

    /// Since the last [`Self::forget`].
    fn hears(&self, other: usize) -> bool {
        dc_voice::sim::report(&format!("session-{}", self.label))
            .tones
            .iter()
            .any(|(hz, level)| *hz == TONES[other] && *level > 0.05)
    }

    fn sees(&self, other: usize) -> bool {
        self.pictures
            .lock()
            .unwrap()
            .get(&user(other))
            .is_some_and(|count| *count > 10)
    }
}

/// What does not work between `people`, as text; empty when everyone hears and sees everyone.
fn missing(people: &[&Person]) -> Vec<String> {
    let mut out = Vec::new();
    for a in people {
        for b in people.iter().filter(|b| b.index != a.index) {
            if !a.hears(b.index) {
                out.push(format!("{} does not hear {}", a.index, b.index));
            }
            if !a.sees(b.index) {
                out.push(format!("{} does not see {}", a.index, b.index));
            }
        }
    }
    out
}

async fn settle(people: &[&Person], limit: Duration) -> Result<Duration, Vec<String>> {
    let started = Instant::now();
    for person in people {
        person.forget();
    }
    loop {
        let missing = missing(people);
        if missing.is_empty() {
            return Ok(started.elapsed());
        }
        if started.elapsed() > limit {
            return Err(missing);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

struct Outage {
    name: &'static str,
    /// How long participant 0 is offline; with `both`, participant 1 too.
    lasts: Duration,
    both: bool,
    /// How long the server waits for a silent socket, and then for a resume.
    silence: Duration,
    grace: Duration,
    replay: Replay,
    /// Participant 2 joins, or leaves, while participant 0 is offline.
    joins_meanwhile: bool,
    leaves_meanwhile: bool,
}

/// A server that keeps the session and sends what was missed.
const RESUMED: Outage = Outage {
    name: "resumed",
    lasts: secs(6),
    both: false,
    silence: secs(2),
    grace: secs(60),
    replay: Replay::AfterResumed,
    joins_meanwhile: false,
    leaves_meanwhile: false,
};

/// A server that forgot the session (op 7 gets 4006): the connection starts over.
const GONE: Outage = Outage {
    name: "gone",
    grace: secs(1),
    ..RESUMED
};

const fn secs(seconds: u64) -> Duration {
    Duration::from_secs(seconds)
}

/// How long anything may take. A busy machine needs many seconds to open one simulated camera's encoder.
const LIMIT: Duration = secs(90);

/// Two scenarios at a time: each runs up to four cameras.
fn turn() -> MutexGuard<'static, ()> {
    static TURNS: [Mutex<()>; 2] = [Mutex::new(()), Mutex::new(())];
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    TURNS[NEXT.fetch_add(1, Ordering::Relaxed) % TURNS.len()]
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

fn runtime() -> tokio::runtime::Runtime {
    dc_voice::sim::activate();
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap()
}

/// Two people talk with their cameras on, the outage passes, and everyone hears and sees everyone again, a person who
/// joins afterwards included.
fn run(outage: Outage) {
    let _turn = turn();
    runtime().block_on(async {
        let server = VoiceServer::start().await.unwrap();
        server.set_heartbeat_interval(1000.0);
        server.set_session_life(Some(outage.silence), outage.grace);
        server.set_replay(outage.replay);
        let mut lines = Vec::new();
        for index in 0..2 {
            let label = format!("{}-{index}", outage.name);
            lines.push(Line::start(&server, &label).await.unwrap());
        }
        let a = Person::join(&server, outage.name, 0, Some(&lines[0]));
        let b = Person::join(&server, outage.name, 1, Some(&lines[1]));
        let mut c = outage
            .leaves_meanwhile
            .then(|| Person::join(&server, outage.name, 2, None));
        let talking: Vec<&Person> = [&a, &b].into_iter().chain(&c).collect();
        let before = settle(&talking, LIMIT).await;
        assert!(before.is_ok(), "before the outage: {before:?}");
        let lines = &lines[..1 + usize::from(outage.both)];
        for line in lines {
            line.cut();
        }
        tokio::time::sleep(outage.lasts / 2).await;
        if let Some(leaver) = c.take() {
            leaver.controls.disconnect();
        } else if outage.joins_meanwhile {
            c = Some(Person::join(&server, outage.name, 2, None));
        }
        let mut people: Vec<&Person> = [&a, &b].into_iter().chain(&c).collect();
        tokio::time::sleep(outage.lasts / 2).await;
        for line in lines {
            line.restore();
        }
        let back = settle(&people, LIMIT).await;
        let known = server.log().len();
        let d = Person::join(&server, outage.name, 3, None);
        people.push(&d);
        let later = settle(&people, LIMIT).await;
        let unanswered: Vec<String> = server
            .log()
            .into_iter()
            .skip(known)
            .filter(|line| line.contains("no op 23"))
            .collect();
        println!(
            "{}: back {back:?}, with a later participant {later:?}",
            outage.name
        );
        for person in &people {
            println!("{}: {:?}", person.label, person.changes());
            person.controls.disconnect();
        }
        assert!(
            back.is_ok() && later.is_ok() && unanswered.is_empty(),
            "{}: back {back:?}, with a later participant {later:?}\n{}",
            outage.name,
            server.log().join("\n")
        );
    });
}

#[test]
fn a_person_who_joined_during_the_outage_is_there_after_it() {
    run(Outage {
        name: "resumed-join",
        joins_meanwhile: true,
        ..RESUMED
    });
}

#[test]
fn a_person_who_left_during_the_outage_does_not_hold_the_others_back() {
    run(Outage {
        name: "resumed-leave",
        leaves_meanwhile: true,
        ..RESUMED
    });
}

#[test]
fn a_session_the_server_forgot_starts_over_with_the_camera() {
    run(Outage {
        joins_meanwhile: true,
        ..GONE
    });
}

#[test]
fn both_people_offline_find_each_other_again() {
    run(Outage {
        name: "both-gone",
        both: true,
        ..GONE
    });
}

/// Past the resume window and its attempts, whatever the server kept.
#[test]
#[ignore = "the resume window is a minute"]
fn an_outage_past_the_resume_window_starts_over() {
    run(Outage {
        name: "past-window",
        lasts: secs(75),
        grace: secs(300),
        joins_meanwhile: true,
        ..RESUMED
    });
}

/// The server sends nothing of what the session missed: the group went on without it.
#[test]
fn a_group_change_that_was_never_sent_again_starts_the_connection_over() {
    run(Outage {
        name: "missed-join",
        replay: Replay::None,
        joins_meanwhile: true,
        ..RESUMED
    });
}

#[test]
fn a_departure_that_was_never_sent_again_starts_the_connection_over() {
    run(Outage {
        name: "missed-leave",
        replay: Replay::None,
        leaves_meanwhile: true,
        ..RESUMED
    });
}

/// The camera off before it finished opening stays off.
#[test]
fn a_camera_turned_off_while_it_opens_is_closed() {
    let _turn = turn();
    runtime().block_on(async {
        let server = VoiceServer::start().await.unwrap();
        let a = Person::join(&server, "opening", 0, None);
        let b = Person::join(&server, "opening", 1, None);
        settle(&[&a, &b], LIMIT).await.unwrap();
        a.controls.set_camera(None);
        for wait in [0, 10, 25, 50] {
            a.controls.set_camera(Some("sim".to_owned()));
            tokio::time::sleep(Duration::from_millis(wait)).await;
            a.controls.set_camera(None);
            tokio::time::sleep(Duration::from_millis(300)).await;
            a.pictures.lock().unwrap().clear();
            tokio::time::sleep(Duration::from_millis(200)).await;
            let own = a.pictures.lock().unwrap().get(&user(0)).copied();
            assert_eq!(own, None, "the camera runs on, off after {wait} ms");
        }
        a.controls.disconnect();
        b.controls.disconnect();
    });
}

/// One end of a Go Live stream, connected again a second after every end it did not ask for, as the app does.
fn stream(
    server: &Arc<VoiceServer>,
    label: &str,
    index: usize,
    role: Role,
    endpoint: String,
    screen: &Controls,
) -> StreamControls {
    let session = format!("stream-{label}");
    let token = server.issue(Ticket {
        user: user(index),
        session: session.clone(),
        server_id: 9001,
        channel_id: 9000,
        label: label.to_owned(),
    });
    let join = move || StreamJoin {
        key: StreamKey::Guild {
            guild: ROOM.0,
            channel: ROOM.1,
            owner: user(0),
        },
        role,
        endpoint: endpoint.clone(),
        token: token.clone(),
        session_id: session.clone(),
        server_id: 9001,
        channel_id: 9000,
        user_id: user(index),
        stage: false,
    };
    let first = StreamControls::new();
    first.set_previews(false);
    let (mut controls, hub) = (first.clone(), screen.hub());
    tokio::spawn(async move {
        loop {
            let source = (role == Role::Send).then_some(StreamSource::Synthetic {
                width: 320,
                height: 180,
                fps: 15,
                bitrate: 500_000,
            });
            let (task, mut events) = dc_voice::connect_stream(join(), source, &hub, &controls);
            let mut ended = None;
            while let Some(event) = events.recv().await {
                if let StreamEvent::Ended { reason } = event {
                    ended = Some(reason);
                }
            }
            let _ = task.await;
            if ended.is_none_or(|reason| dc_voice::ended_locally(&reason)) {
                return;
            }
            controls = controls.renew();
            tokio::time::sleep(secs(1)).await;
        }
    });
    first
}

/// Participant 1 watches the stream of participant 0; the network of `offline` goes away and comes back.
fn stream_run(name: &str, offline: usize, grace: Duration) {
    let _turn = turn();
    runtime().block_on(async {
        let server = VoiceServer::start().await.unwrap();
        server.set_heartbeat_interval(1000.0);
        server.set_session_life(Some(secs(2)), grace);
        let labels = [format!("{name}-owner"), format!("{name}-viewer")];
        let line = Line::start(&server, &labels[offline]).await.unwrap();
        let endpoint = |index| {
            if index == offline {
                line.endpoint()
            } else {
                server.endpoint()
            }
        };
        let screens = [Controls::new(), Controls::new()];
        let frames = Arc::new(Mutex::new(0u32));
        let seen = frames.clone();
        screens[1].set_video_sink(Some(Arc::new(move |frame: RemoteFrame| {
            if frame.source == VideoSource::Stream(user(0)) {
                *seen.lock().unwrap() += 1;
            }
        })));
        let ends = [Role::Send, Role::Watch]
            .into_iter()
            .enumerate()
            .map(|(index, role)| {
                stream(
                    &server,
                    &labels[index],
                    index,
                    role,
                    endpoint(index),
                    &screens[index],
                )
            });
        let ends: Vec<StreamControls> = ends.collect();
        let flows = |limit: Duration| {
            let frames = frames.clone();
            async move {
                *frames.lock().unwrap() = 0;
                let started = Instant::now();
                while *frames.lock().unwrap() < 20 && started.elapsed() < limit {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                (*frames.lock().unwrap() >= 20).then(|| started.elapsed())
            }
        };
        assert!(flows(LIMIT).await.is_some(), "before the outage");
        line.cut();
        tokio::time::sleep(secs(6)).await;
        line.restore();
        let back = flows(LIMIT).await;
        println!("{name}: back {back:?}");
        for end in &ends {
            end.stop();
        }
        assert!(back.is_some(), "{name}\n{}", server.log().join("\n"));
    });
}

#[test]
fn a_watched_stream_comes_back() {
    stream_run("watch-resumed", 1, secs(60));
    stream_run("watch-gone", 1, secs(1));
}

#[test]
fn a_sent_stream_comes_back() {
    stream_run("send-resumed", 0, secs(60));
    stream_run("send-gone", 0, secs(1));
}
