//! The whole chain without a window: gateway answers, two `dc-voice` clients in a call on the simulated voice server
//! (signalling, UDP, transport encryption, DAVE), a Go Live stream sent by one and watched by the other, decoded
//! pictures counted where the viewer receives them. Scenario (a) of the simulator's report, then (b) with the server's
//! feedback switched. Small pictures, generous bounds: it must hold on a loaded machine.
use dc_callsim::{Feedback, Setup, Sim};
use serde_json::Value;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn wait(what: &str, limit: Duration, mut done: impl FnMut() -> bool) {
    eprintln!("waiting: {what}");
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < limit, "{what} within {limit:?}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
#[ignore = "real-time offscreen grace plus a full subscription refresh (~40s)"]
fn a_hidden_viewer_stops_cameras_without_silencing_the_call() {
    let sim = Sim::start(
        Setup {
            me: 5500,
            my_session: "hidden-viewer".into(),
            guild: 0,
            channel: 5600,
            people: vec![5501, 5502],
        },
        Arc::new(|_, _| {}),
    )
    .unwrap();
    let timeout = Duration::from_secs(20);
    for name in ["speaker", "viewer"] {
        sim.peer_add(name, false);
    }
    wait("both peers connect", timeout, || {
        sim.peer_connected("speaker") && sim.peer_connected("viewer")
    });
    let viewer = sim.peer_session("viewer").unwrap();
    let plan = dc_voice::sim::plan(&sim.peer_session("speaker").unwrap());
    let tone = plan.tone_hz.unwrap();
    let hears_voice = || {
        dc_voice::sim::report(&viewer)
            .tones
            .iter()
            .any(|(hz, amplitude)| *hz == tone && *amplitude > 0.001)
    };
    let level = || {
        sim.conn_report("speaker", false)
            .and_then(|r| r.requested_level)
    };
    let report = || sim.conn_report("viewer", false).unwrap();
    sim.peer_camera("speaker", true);
    wait("voice and camera arrive", timeout, || {
        level() == Some(100) && hears_voice()
    });
    sim.peer_stream_start("speaker", 320, 180, 15, dc_media::sim::Content::Motion);
    std::thread::sleep(Duration::from_millis(300));
    sim.peer_watch("viewer", "speaker");
    wait("video reaches the viewer", timeout, || {
        sim.peer_summary("viewer", "speaker", "stream", Duration::from_secs(2))
            .is_some_and(|s| s.pictures > 0)
    });
    let before = report();
    sim.peer_video_hidden("viewer", true);
    wait(
        "the offscreen grace expires",
        Duration::from_secs(45),
        || level() == Some(0),
    );
    let hidden = report();
    // The simulator forwards audio independently. Check the actual wildcard
    // as well, so it cannot hide a request that silences other media.
    assert!(
        hidden.media_default > 0,
        "op 15 must disable only camera SSRCs"
    );
    std::thread::sleep(Duration::from_secs(6));
    let later = report();
    assert_eq!(level(), Some(0));
    assert!(later.media_default > 0);
    assert!(later.audio_down.0 > hidden.audio_down.0);
    assert!(
        hears_voice(),
        "the speaker's tone is still in the last second of output"
    );
    sim.peer_video_hidden("viewer", false);
    wait("camera resumes with the same call", timeout, || {
        level() == Some(100)
            && sim
                .peer_summary("viewer", "speaker", "camera", Duration::from_secs(2))
                .is_some_and(|s| s.pictures > 0)
    });
    assert_eq!(report().audio_ssrc, before.audio_ssrc);
    for name in ["viewer", "speaker"] {
        sim.peer_leave(name);
    }
}

#[test]
fn camera_preferences_follow_joins_and_keep_other_receivers_independent() {
    let sim = Sim::start(
        Setup {
            me: 5100,
            my_session: "camera-grid".into(),
            guild: 0,
            channel: 5200,
            people: vec![5101, 5102, 5103],
        },
        Arc::new(|_, _| {}),
    )
    .unwrap();
    let timeout = Duration::from_secs(20);
    let names = ["first", "second", "listener"];
    for name in names {
        sim.peer_add(name, false);
    }
    wait("the camera call connects", timeout, || {
        names.iter().all(|name| sim.peer_connected(name))
    });
    let first = sim.peer_user("first").unwrap();
    let second = sim.peer_user("second").unwrap();
    // One viewer of both cameras. The other endpoints only send, so
    // their own requests cannot raise the maximum for either camera.
    sim.peer_disabled_cameras("first", &[second]);
    sim.peer_disabled_cameras("second", &[first]);
    let request = |name| sim.conn_report(name, false).and_then(|r| r.requested_level);
    let receiving = |name| {
        sim.peer_summary("listener", name, "camera", Duration::from_secs(2))
            .is_some_and(|s| s.pictures > 0)
    };
    sim.peer_camera("first", true);
    wait("a single full-size camera", timeout, || {
        request("first") == Some(100) && receiving("first")
    });
    sim.peer_camera("second", true);
    wait("two cameras share the budget", timeout, || {
        request("first") == Some(90)
            && request("second") == Some(90)
            && receiving("first")
            && receiving("second")
    });
    sim.peer_disabled_cameras("listener", &[second]);
    wait("only the second camera stops", timeout, || {
        request("first") == Some(100)
            && request("second") == Some(0)
            && receiving("first")
            && !receiving("second")
    });
    let before = sim.conn_report("listener", false).unwrap();
    sim.peer_disabled_cameras("first", &[]);
    wait(
        "a different receiver still gets the second camera",
        timeout,
        || {
            request("second") == Some(100)
                && sim
                    .peer_summary("first", "second", "camera", Duration::from_secs(2))
                    .is_some_and(|s| s.pictures > 0)
        },
    );
    assert!(!receiving("second"));
    sim.peer_disabled_cameras("listener", &[]);
    wait(
        "the listener can resume without a reconnect",
        timeout,
        || {
            receiving("second")
                && receiving("first")
                && request("first") == Some(90)
                && request("second") == Some(100)
        },
    );
    let after = sim.conn_report("listener", false).unwrap();
    assert_eq!(after.audio_ssrc, before.audio_ssrc);
    assert!(after.audio_down.0 > before.audio_down.0);
    assert_eq!((after.audio_down.1, after.audio_down.2), (0, 0));
    for name in names {
        sim.peer_leave(name);
    }
}

/// Two motion patterns share a single downlink. Test with a quiet build
/// machine so scheduling delays do not look like packet loss.
#[test]
#[ignore = "real-time two-camera bandwidth replay (~18s)"]
fn constrained_camera_grid_keeps_audio_and_both_pictures_moving() {
    constrained_grid(false);
}

#[test]
#[ignore = "real-time two-camera full-quality peers (~22s)"]
fn constrained_camera_grid_recovers_when_other_receivers_need_full_size() {
    constrained_grid(true);
}

#[test]
#[ignore = "real-time two-camera sustained bottleneck and recovery (~130s)"]
fn full_size_camera_grid_retains_audio_during_rate_recovery() {
    let sim = camera_room(true);
    let duration = Duration::from_secs(10);
    std::thread::sleep(duration);
    let mut prev = sim.conn_report("listener", false).unwrap();
    let mut healthy = true;
    let mut final_kbps = 0;
    for i in 0..12 {
        if i == 6 {
            sim.set_link(
                "listener",
                dc_callsim::Shape {
                    capacity_bps: Some(9_500_000),
                    delay_ms: 26,
                    jitter_ms: 5,
                    queue_ms: 160,
                    ..Default::default()
                },
            );
        }
        std::thread::sleep(duration);
        let now = sim.conn_report("listener", false).unwrap();
        let packets = now.audio_down.0 - prev.audio_down.0;
        let drops = now.audio_down.2 - prev.audio_down.2;
        let cameras = ["red", "blue"].map(|name| {
            let view = sim
                .peer_summary("listener", name, "camera", duration)
                .unwrap_or_default();
            (view.fps, view.longest_gap_ms)
        });
        let bytes: u64 = now.series.video_out.iter().rev().skip(1).take(9).sum();
        final_kbps = bytes * 8 / 9_000;
        eprintln!(
            "step {i} video {final_kbps} kbps, cameras {cameras:?}, audio {packets} drops {drops}, keyframes {}, nacks {}",
            now.plis_from - prev.plis_from,
            now.nacks_from - prev.nacks_from
        );
        healthy &= packets > 300
            && drops * 100 < packets
            && cameras.iter().all(|&(fps, gap)| fps >= 15. && gap < 1000);
        prev = now;
    }
    for name in ["red", "blue", "listener"] {
        sim.peer_leave(name);
    }
    assert!(healthy, "camera adaptation interrupted the call");
    assert!(
        final_kbps > 3_600,
        "the camera budget must rise again on the clear path"
    );
}

fn camera_room(other_viewers: bool) -> Sim {
    let sim = Sim::start(
        Setup {
            me: 5300,
            my_session: "constrained-camera-grid".into(),
            guild: 0,
            channel: 5400,
            people: vec![5301, 5302, 5303],
        },
        Arc::new(|_, _| {}),
    )
    .unwrap();
    let names = ["red", "blue", "listener"];
    for name in names {
        sim.peer_add(name, false);
    }
    wait("camera endpoints ready", Duration::from_secs(20), || {
        names.iter().all(|name| sim.peer_connected(name))
    });
    let red = sim.peer_user("red").unwrap();
    let blue = sim.peer_user("blue").unwrap();
    if !other_viewers {
        sim.peer_disabled_cameras("red", &[blue]);
        sim.peer_disabled_cameras("blue", &[red]);
    }
    let level = if other_viewers { 100 } else { 90 };
    sim.set_link(
        "listener",
        dc_callsim::Shape {
            capacity_bps: Some(2_800_000),
            delay_ms: 26,
            jitter_ms: 5,
            queue_ms: 160,
            ..Default::default()
        },
    );
    sim.peer_camera("red", true);
    std::thread::sleep(Duration::from_millis(460));
    sim.peer_camera("blue", true);
    wait(
        "both publishers see the highest requested level",
        Duration::from_secs(15),
        || {
            ["red", "blue"].iter().all(|name| {
                sim.conn_report(name, false)
                    .is_some_and(|c| c.requested_level == Some(level))
            })
        },
    );
    sim
}

fn constrained_grid(other_viewers: bool) {
    let sim = camera_room(other_viewers);
    let names = ["red", "blue", "listener"];
    // Exclude the initial camera starts and observe the settled stream.
    std::thread::sleep(Duration::from_secs(if other_viewers { 10 } else { 6 }));
    let before = sim.conn_report("listener", false).unwrap();
    let duration = Duration::from_secs(10);
    std::thread::sleep(duration);
    let after = sim.conn_report("listener", false).unwrap();
    let summary = ["red", "blue"].map(|name| {
        sim.peer_summary("listener", name, "camera", duration)
            .unwrap_or_default()
    });
    let audio_packets = after.audio_down.0 - before.audio_down.0;
    let dropped = after.audio_down.2 - before.audio_down.2;
    eprintln!("audio: {audio_packets} packets, {dropped} queue drops, video: {summary:?}");
    eprintln!("{}", sim.stats(duration));
    for name in names {
        sim.peer_leave(name);
    }
    assert!(audio_packets > 300 && dropped * 100 < audio_packets);
    for view in summary {
        assert!(view.fps >= 15. && view.longest_gap_ms < 1000);
    }
}

#[test]
fn a_stream_flows_end_to_end_and_survives_feedback_changes() {
    let dispatches: Arc<Mutex<Vec<(String, Value)>>> = Arc::default();
    let seen = dispatches.clone();
    let sim = Sim::start(
        Setup {
            me: 1000,
            my_session: "test-session".into(),
            guild: 0,
            channel: 3000,
            people: vec![2001, 2002],
        },
        Arc::new(move |name, data| seen.lock().unwrap().push((name, data))),
    )
    .unwrap();
    sim.peer_add("a", false);
    sim.peer_add("b", false);
    wait("both participants connect", Duration::from_secs(15), || {
        sim.peer_connected("a") && sim.peer_connected("b")
    });

    // (a) b goes live, a watches.
    sim.peer_stream_start("b", 320, 180, 30, dc_media::sim::Content::Motion);
    std::thread::sleep(Duration::from_millis(300));
    sim.peer_watch("a", "b");
    wait(
        "a's first picture of b's stream",
        Duration::from_secs(10),
        || {
            sim.peer_summary("a", "b", "stream", Duration::from_secs(60))
                .is_some_and(|summary| summary.pictures > 0)
        },
    );
    std::thread::sleep(Duration::from_secs(2));
    let watched = sim
        .peer_summary("a", "b", "stream", Duration::from_secs(2))
        .unwrap();
    assert!(
        watched.fps > 8.0,
        "{}\n{}",
        watched.line(),
        sim.stats(Duration::from_secs(5))
    );
    assert!(watched.longest_gap_ms < 1500, "{}", watched.line());
    assert_eq!(watched.size, (320, 180));
    // The app heard of the stream through b's voice state.
    assert!(dispatches.lock().unwrap().iter().any(|(name, data)| {
        name == "VOICE_STATE_UPDATE" && data["user_id"] == "2002" && data["self_stream"] == true
    }));

    // A live source change keeps the viewer connected. Verify both the RTP
    // clock on the wire and the replacement pictures at the receiving end.
    let before = sim.conn_report("b", true).unwrap();
    assert_eq!(before.video_timestamp_rewinds, Some(0));
    for (width, height, fps) in [(384, 216, 60), (320, 180, 30)] {
        // The last choice must win even if an intermediate source is opening or closing.
        assert!(sim.peer_stream_reconfigure("b", 480, 270, 30));
        assert!(sim.peer_stream_reconfigure("b", width, height, fps));
        wait(
            "viewer draws the new source",
            Duration::from_secs(10),
            || {
                sim.peer_summary("a", "b", "stream", Duration::from_secs(10))
                    .is_some_and(|summary| summary.size == (width, height))
            },
        );
        let after = sim.conn_report("b", true).unwrap();
        assert_eq!(after.audio_ssrc, before.audio_ssrc);
        assert_eq!(after.video_timestamp_rewinds, Some(0));
    }

    // (b) a goes live, b watches; then the server stops all feedback and the stream keeps flowing.
    sim.peer_stream_start("a", 320, 180, 30, dc_media::sim::Content::Static);
    std::thread::sleep(Duration::from_millis(300));
    sim.peer_watch("b", "a");
    wait(
        "b's first picture of a's stream",
        Duration::from_secs(10),
        || {
            sim.peer_summary("b", "a", "stream", Duration::from_secs(60))
                .is_some_and(|summary| summary.pictures > 0)
        },
    );
    sim.set_feedback(Feedback {
        transport_cc: false,
        receiver_reports: false,
        remb: false,
    });
    std::thread::sleep(Duration::from_secs(2));
    let silent = sim
        .peer_summary("b", "a", "stream", Duration::from_secs(2))
        .unwrap();
    // A static desktop may skip identical pictures, so only delivery is asserted.
    assert!(silent.pictures > 0, "{}", silent.line());
    let report = sim.conn_report("a", true).expect("a's stream connection");
    assert!(
        report.series.video_in.iter().sum::<u64>() > 10_000,
        "{report:?}"
    );

    // Everything goes when they leave.
    sim.peer_leave("a");
    sim.peer_leave("b");
    wait("every connection closes", Duration::from_secs(10), || {
        sim.connections() == 0
    });
    assert_eq!(dc_voice::sim::refused_endpoints(), 0);
}

#[test]
fn peer_leave_in_two_person_call_keeps_voice_and_go_live_stream_connected() {
    let dispatches: Arc<Mutex<Vec<(String, Value)>>> = Arc::default();
    let seen = dispatches.clone();
    let sim = Sim::start(
        Setup {
            me: 1000,
            my_session: "test-session".into(),
            guild: 0,
            channel: 3001,
            people: vec![2001, 2002],
        },
        Arc::new(move |name, data| seen.lock().unwrap().push((name, data))),
    )
    .unwrap();
    sim.peer_add("a", false);
    sim.peer_add("b", false);
    wait("both participants connect", Duration::from_secs(15), || {
        sim.peer_connected("a") && sim.peer_connected("b")
    });

    // Wait for initial DAVE group readiness before a starts Go Live and b watches.
    sim.peer_stream_start("a", 320, 180, 30, dc_media::sim::Content::Motion);
    std::thread::sleep(Duration::from_millis(300));
    sim.peer_watch("b", "a");
    wait(
        "b receives a's stream pictures",
        Duration::from_secs(10),
        || {
            sim.peer_summary("b", "a", "stream", Duration::from_secs(60))
                .is_some_and(|summary| summary.pictures > 0)
        },
    );

    // Remote peer leaves cleanly: SFU sends op 13 ClientDisconnect and op 27 Remove (2 -> 1).
    sim.peer_leave("b");
    std::thread::sleep(Duration::from_secs(2));

    // Sole surviving streamer must keep BOTH voice and Go Live stream alive across removal.
    assert!(sim.peer_connected("a"), "voice disconnected when peer left");
    assert!(
        sim.conn_report("a", false).is_some(),
        "voice connection vanished when peer left"
    );
    assert!(
        sim.conn_report("a", true).is_some(),
        "Go Live stream connection vanished when peer left"
    );
    let events = sim.peer_events("a");
    assert!(
        !events.iter().any(|event| event.contains("] Disconnected")),
        "unexpected disconnect for sole survivor: {events:?}"
    );

    sim.peer_leave("a");
    wait("every connection closes", Duration::from_secs(10), || {
        sim.connections() == 0
    });
    assert_eq!(dc_voice::sim::refused_endpoints(), 0);
}

#[test]
fn repairs_continue_after_an_op_12_moves_the_retransmission_ssrc_mid_stream() {
    let sim = Sim::start(
        Setup {
            me: 1000,
            my_session: "test-session".into(),
            guild: 0,
            channel: 3002,
            people: vec![2001, 2002],
        },
        Arc::new(|_, _| {}),
    )
    .unwrap();
    sim.peer_add("a", false);
    sim.peer_add("b", false);
    wait("both participants connect", Duration::from_secs(15), || {
        sim.peer_connected("a") && sim.peer_connected("b")
    });
    let session = sim.peer_session("a").unwrap();
    let owner = sim.peer_user("b").unwrap();
    let received = || dc_voice::sim::stream_received(&session, owner).unwrap_or_default();

    sim.peer_stream_start("b", 320, 180, 30, dc_media::sim::Content::Motion);
    std::thread::sleep(Duration::from_millis(300));
    sim.peer_watch("a", "b");
    wait(
        "a's first picture of b's stream",
        Duration::from_secs(10),
        || {
            sim.peer_summary("a", "b", "stream", Duration::from_secs(60))
                .is_some_and(|summary| summary.pictures > 0)
        },
    );
    // Holes in a's path, which retransmissions fill.
    sim.set_link(
        "a",
        dc_callsim::Shape {
            loss_percent: 5.0,
            ..dc_callsim::Shape::default()
        },
    );
    wait(
        "a repairs holes on the announced RTX SSRC",
        Duration::from_secs(15),
        || received().repaired >= 3,
    );

    let moved = sim.stream_move_rtx("b");
    assert!(moved.contains("moved"), "{moved}");
    // Retransmissions already on their way when the op 12 lands may arrive first; give it a second.
    std::thread::sleep(Duration::from_secs(1));
    let settled = received();
    wait(
        "a repairs holes on the moved RTX SSRC",
        Duration::from_secs(15),
        || received().repaired >= settled.repaired + 3,
    );
    let after = received();
    assert_eq!(
        after.rtx_unknown_ssrc,
        settled.rtx_unknown_ssrc,
        "retransmissions on the moved SSRC are bound: {after:?}\n{}",
        sim.log().join("\n")
    );
    assert!(after.rtx_received > settled.rtx_received, "{after:?}");
    let moved = sim
        .conn_report("b", true)
        .expect("b's stream connection")
        .rtx_moved;
    assert!(
        moved > 0,
        "the server forwarded retransmissions on the moved SSRC"
    );

    sim.peer_leave("a");
    sim.peer_leave("b");
    wait("every connection closes", Duration::from_secs(10), || {
        sim.connections() == 0
    });
}

/// The outbound half of the streamer's media path dies (a NAT mapping or a socket stops passing its datagrams) while
/// the server's reports still reach it. The viewer's picture froze until the share was started again; now the streamer
/// notices that no transport-wide feedback describes its media, rebinds its socket and the stream comes back.
#[test]
fn a_stream_whose_uplink_goes_deaf_comes_back_on_a_fresh_socket() {
    let sim = Sim::start(
        Setup {
            me: 1000,
            my_session: "test-session".into(),
            guild: 0,
            channel: 3003,
            people: vec![2001, 2002],
        },
        Arc::new(|_, _| {}),
    )
    .unwrap();
    sim.peer_add("a", false);
    sim.peer_add("b", false);
    wait("both participants connect", Duration::from_secs(15), || {
        sim.peer_connected("a") && sim.peer_connected("b")
    });
    sim.peer_stream_start("a", 320, 180, 30, dc_media::sim::Content::Motion);
    std::thread::sleep(Duration::from_millis(300));
    sim.peer_watch("b", "a");
    wait(
        "b's first picture of a's stream",
        Duration::from_secs(10),
        || {
            sim.peer_summary("b", "a", "stream", Duration::from_secs(60))
                .is_some_and(|summary| summary.pictures > 0)
        },
    );
    // Transport-wide feedback flows before the path breaks.
    std::thread::sleep(Duration::from_secs(2));

    // The real server sends REMB besides transport-wide feedback; the freeze kept the one and lost the other.
    sim.set_feedback(Feedback {
        remb: true,
        ..Feedback::default()
    });
    std::thread::sleep(Duration::from_secs(1));
    let deaf = sim.stream_deafen_uplink("a");
    assert!(deaf.starts_with("1 "), "{deaf}");
    // As in the freezes this reproduces: the server's REMB still reaches the stream, its transport-wide feedback stops.
    std::thread::sleep(Duration::from_millis(500));
    let before = sim.conn_report("a", true).unwrap();
    std::thread::sleep(Duration::from_millis(1000));
    let during = sim.conn_report("a", true).unwrap();
    assert!(during.rembs_to > before.rembs_to, "REMB stopped");
    assert_eq!(during.transport_feedback_to, before.transport_feedback_to);
    let frozen = sim
        .peer_summary("b", "a", "stream", Duration::from_secs(1))
        .unwrap();
    assert_eq!(frozen.pictures, 0, "the stream froze: {}", frozen.line());

    // One stall window (5 s) and the fresh socket's first keyframe.
    wait("b sees a's stream again", Duration::from_secs(15), || {
        sim.peer_summary("b", "a", "stream", Duration::from_secs(1))
            .is_some_and(|summary| summary.pictures >= 5)
    });
    let log = sim.log().join("\n");
    assert!(log.contains("moved to a new address"), "{log}");
    std::thread::sleep(Duration::from_secs(2));
    let back = sim
        .peer_summary("b", "a", "stream", Duration::from_secs(2))
        .unwrap();
    assert!(back.fps > 8.0, "{}", back.line());

    sim.peer_leave("a");
    sim.peer_leave("b");
    wait("every connection closes", Duration::from_secs(10), || {
        sim.connections() == 0
    });
}

/// The server stops hearing the stream's connection on every socket, a fresh one too: after two fresh sockets the
/// connection ends as NO_ROUTE, which the app answers by connecting the stream again.
#[test]
fn a_stream_that_fresh_sockets_do_not_bring_back_ends_as_no_route() {
    let sim = Sim::start(
        Setup {
            me: 1000,
            my_session: "test-session".into(),
            guild: 0,
            channel: 3004,
            people: vec![2001, 2002],
        },
        Arc::new(|_, _| {}),
    )
    .unwrap();
    sim.peer_add("a", false);
    sim.peer_add("b", false);
    wait("both participants connect", Duration::from_secs(15), || {
        sim.peer_connected("a") && sim.peer_connected("b")
    });
    sim.peer_stream_start("a", 320, 180, 30, dc_media::sim::Content::Motion);
    std::thread::sleep(Duration::from_millis(300));
    sim.peer_watch("b", "a");
    wait(
        "b's first picture of a's stream",
        Duration::from_secs(10),
        || {
            sim.peer_summary("b", "a", "stream", Duration::from_secs(60))
                .is_some_and(|summary| summary.pictures > 0)
        },
    );
    std::thread::sleep(Duration::from_secs(2));

    let deaf = sim.stream_deafen_connection("a");
    assert!(deaf.starts_with("1 "), "{deaf}");
    let deafened = Instant::now();
    let ended = |events: &[String]| {
        events
            .iter()
            .any(|line| line.contains("own stream Ended") && line.contains("no route"))
    };
    wait("a's stream connection ends as no route", Duration::from_secs(30), || {
        ended(&sim.peer_events("a"))
    });
    // Two fresh sockets first: one stall window, then two more before giving up.
    let took = deafened.elapsed();
    assert!(took >= Duration::from_secs(14), "{took:?}");
    let log = sim.log().join("\n");
    assert!(log.contains("moved to a new address"), "{log}");

    sim.peer_leave("a");
    sim.peer_leave("b");
    wait("every connection closes", Duration::from_secs(10), || {
        sim.connections() == 0
    });
}

/// A long Go Live stream, `SOAK_MINUTES` long (40 by default): every ten seconds it prints what the watcher received
/// and what the stream connection sent and got feedback for, so a freeze shows where it starts. Ten minutes before
/// the end the server stops hearing the stream's socket; the stream has to come back on its own. Run it with
/// `cargo test -p dc-callsim --test chain long_stream_soak -- --ignored --nocapture`.
#[test]
#[ignore = "runs for tens of minutes"]
fn long_stream_soak() {
    let minutes: u64 = std::env::var("SOAK_MINUTES")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(40);
    let sim = Sim::start(
        Setup {
            me: 1000,
            my_session: "test-session".into(),
            guild: 0,
            channel: 3005,
            people: vec![2001, 2002],
        },
        Arc::new(|_, _| {}),
    )
    .unwrap();
    sim.peer_add("a", false);
    sim.peer_add("b", false);
    wait("both participants connect", Duration::from_secs(15), || {
        sim.peer_connected("a") && sim.peer_connected("b")
    });
    sim.peer_stream_start("a", 320, 180, 30, dc_media::sim::Content::Motion);
    std::thread::sleep(Duration::from_millis(300));
    sim.peer_watch("b", "a");
    wait(
        "b's first picture of a's stream",
        Duration::from_secs(10),
        || {
            sim.peer_summary("b", "a", "stream", Duration::from_secs(60))
                .is_some_and(|summary| summary.pictures > 0)
        },
    );

    let started = Instant::now();
    let total = Duration::from_secs(minutes * 60);
    let deafen_at = total.saturating_sub(Duration::from_secs(600));
    let mut deafened = false;
    let mut frozen_windows = Vec::new();
    let mut last = 0u64;
    while started.elapsed() < total {
        std::thread::sleep(Duration::from_secs(10));
        let at = started.elapsed();
        if !deafened && at >= deafen_at {
            deafened = true;
            println!("[{:>5} s] {}", at.as_secs(), sim.stream_deafen_uplink("a"));
        }
        let summary = sim
            .peer_summary("b", "a", "stream", Duration::from_secs(10))
            .unwrap();
        let report = sim.conn_report("a", true);
        let heard: u64 = report
            .as_ref()
            .map_or(0, |report| report.series.video_in.iter().rev().take(10).sum());
        let feedback = report.as_ref().map_or(0, |report| report.transport_feedback_to);
        println!(
            "[{:>5} s] watcher: {:>4} pictures, {:>5.1} fps, longest gap {:>5} ms | server heard {:>8} video bytes, sent {:>4} feedback reports",
            at.as_secs(),
            summary.pictures,
            summary.fps,
            summary.longest_gap_ms,
            heard,
            feedback.saturating_sub(last),
        );
        last = feedback;
        if summary.pictures == 0 {
            frozen_windows.push(at.as_secs());
        }
    }
    let log = sim.log().join("\n");
    assert!(log.contains("moved to a new address"), "{log}");
    // The one outage costs at most the stall window and the fresh socket's keyframe: two ten-second windows.
    assert!(frozen_windows.len() <= 1, "frozen windows at {frozen_windows:?}");
    let tail = sim
        .peer_summary("b", "a", "stream", Duration::from_secs(10))
        .unwrap();
    assert!(tail.fps > 8.0, "{}", tail.line());

    sim.peer_leave("a");
    sim.peer_leave("b");
    wait("every connection closes", Duration::from_secs(10), || {
        sim.connections() == 0
    });
}

/// The sharer's stream audio reaches a viewer: the sound goes out on the stream connection's audio SSRC, the op 12
/// that announces the video names that SSRC, and the viewer plays it. Checked for the first viewer and for one that
/// starts watching after the sound has already been flowing.
#[test]
fn a_viewer_hears_the_stream_audio_of_the_sharer() {
    let sim = Sim::start(
        Setup {
            me: 1000,
            my_session: "test-session".into(),
            guild: 0,
            channel: 3003,
            people: vec![2001, 2002, 2003],
        },
        Arc::new(|_, _| {}),
    )
    .unwrap();
    sim.peer_add("a", false);
    sim.peer_add("b", false);
    sim.peer_add("c", false);
    wait(
        "every participant connects",
        Duration::from_secs(15),
        || sim.peer_connected("a") && sim.peer_connected("b") && sim.peer_connected("c"),
    );
    let tone = dc_voice::sim::plan(&sim.peer_session("b").unwrap())
        .share_tone_hz
        .expect("b's share carries a tone");
    let heard = |name: &str| {
        let session = sim.peer_session(name).unwrap();
        dc_voice::sim::report(&session)
            .tones
            .iter()
            .find(|(hz, _)| *hz == tone)
            .map_or(0.0, |(_, level)| *level)
    };

    sim.peer_stream_start("b", 320, 180, 30, dc_media::sim::Content::Motion);
    std::thread::sleep(Duration::from_millis(300));
    sim.peer_watch("a", "b");
    wait(
        "a's first picture of b's stream",
        Duration::from_secs(10),
        || {
            sim.peer_summary("a", "b", "stream", Duration::from_secs(60))
                .is_some_and(|summary| summary.pictures > 0)
        },
    );
    wait("a hears b's stream audio", Duration::from_secs(10), || {
        heard("a") > 0.02
    });

    // c starts watching once b's sound has long been going out.
    std::thread::sleep(Duration::from_secs(2));
    sim.peer_watch("c", "b");
    wait(
        "c's first picture of b's stream",
        Duration::from_secs(10),
        || {
            sim.peer_summary("c", "b", "stream", Duration::from_secs(60))
                .is_some_and(|summary| summary.pictures > 0)
        },
    );
    wait("c hears b's stream audio", Duration::from_secs(10), || {
        heard("c") > 0.02
    });

    sim.peer_leave("a");
    sim.peer_leave("b");
    sim.peer_leave("c");
    wait("every connection closes", Duration::from_secs(10), || {
        sim.connections() == 0
    });
}
