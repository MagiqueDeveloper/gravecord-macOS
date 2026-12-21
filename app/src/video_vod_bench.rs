//! A local file server for the VOD loader's tests, and the start bench that times a video from its play to its first
//! picture and its sound over a paced connection.
//!
//! The bench is ignored by default. Run it with
//! `GRAVECORD_VOD_BENCH_DIR=<folder of videos> cargo test -p gravecord vod_start_bench -- --ignored --nocapture`;
//! `GRAVECORD_VOD_BENCH_RATES` (MB/s, default `1,5,25`) and `GRAVECORD_VOD_BENCH_MODES` (`range`, `norange`; default
//! both) choose the cases.

use super::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

/// What the server serves and how.
pub(crate) struct ServerConfig {
    pub files: Mutex<std::collections::HashMap<String, Arc<Vec<u8>>>>,
    /// Answer `Range` with 206; off, every answer is the whole file with 200.
    pub ranges: AtomicBool,
    /// Bytes per second of each answer's body (0: unpaced).
    pub rate: AtomicU64,
    /// If non-zero, stall body delivery once `sent >= pause_after` until changed or raised.
    pub pause_after: AtomicU64,
    /// Milliseconds before each answer's head.
    pub latency_ms: AtomicU64,
    /// Requests seen, and the `Range` headers they carried.
    pub requests: AtomicUsize,
    pub ranges_seen: Mutex<Vec<String>>,
    /// Body bytes written over all answers.
    pub sent: AtomicU64,
}

impl ServerConfig {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            files: Mutex::new(std::collections::HashMap::new()),
            ranges: AtomicBool::new(true),
            rate: AtomicU64::new(0),
            pause_after: AtomicU64::new(0),
            latency_ms: AtomicU64::new(0),
            requests: AtomicUsize::new(0),
            ranges_seen: Mutex::new(Vec::new()),
            sent: AtomicU64::new(0),
        })
    }
}

/// Starts the server on a free local port; `http://127.0.0.1:<port>/<name>` serves the file named `name`.
pub(crate) fn serve(config: Arc<ServerConfig>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let config = Arc::clone(&config);
            std::thread::spawn(move || answer(stream, &config));
        }
    });
    port
}

/// Parses `bytes=a-b` / `bytes=a-` into an inclusive range clamped to `len`.
fn parse_range(header: &str, len: usize) -> Option<(usize, usize)> {
    let spec = header.trim().strip_prefix("bytes=")?;
    let (first, last) = spec.split_once('-')?;
    let first: usize = first.trim().parse().ok()?;
    let last = match last.trim() {
        "" => len.checked_sub(1)?,
        value => value.parse::<usize>().ok()?.min(len.checked_sub(1)?),
    };
    (first <= last && first < len).then_some((first, last))
}

fn answer(stream: TcpStream, config: &ServerConfig) {
    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(stream) => stream,
        Err(_) => return,
    });
    let mut request = String::new();
    if reader.read_line(&mut request).is_err() {
        return;
    }
    let mut range_header = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).is_err() || line == "\r\n" || line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("range")
        {
            range_header = Some(value.trim().to_owned());
        }
    }
    config.requests.fetch_add(1, Ordering::SeqCst);
    if let Some(range) = &range_header
        && let Ok(mut seen) = config.ranges_seen.lock()
    {
        seen.push(range.clone());
    }
    let path = request.split_whitespace().nth(1).unwrap_or("/");
    let name = path.rsplit('/').next().unwrap_or("").to_owned();
    let file = config
        .files
        .lock()
        .ok()
        .and_then(|files| files.get(&name).cloned());
    std::thread::sleep(Duration::from_millis(
        config.latency_ms.load(Ordering::SeqCst),
    ));
    let mut stream = stream;
    let Some(file) = file else {
        let _ = stream
            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        return;
    };
    let ranged = config
        .ranges
        .load(Ordering::SeqCst)
        .then(|| {
            range_header
                .as_deref()
                .and_then(|range| parse_range(range, file.len()))
        })
        .flatten();
    let (first, last, head) = match ranged {
        Some((first, last)) => (
            first,
            last,
            format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Type: video/mp4\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {first}-{last}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                file.len(),
                last + 1 - first
            ),
        ),
        None => (
            0,
            file.len().saturating_sub(1),
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                file.len()
            ),
        ),
    };
    if stream.write_all(head.as_bytes()).is_err() {
        return;
    }
    let began = Instant::now();
    let mut sent = 0u64;
    let body = if file.is_empty() {
        &file[..0]
    } else {
        &file[first..=last]
    };
    for chunk in body.chunks(16 * 1024) {
        loop {
            let pause_at = config.pause_after.load(Ordering::SeqCst);
            if pause_at == 0 || sent < pause_at {
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        let rate = config.rate.load(Ordering::SeqCst);
        if rate > 0 {
            let due = Duration::from_secs_f64(sent as f64 / rate as f64);
            if let Some(wait) = due.checked_sub(began.elapsed()) {
                std::thread::sleep(wait);
            }
        }
        if stream.write_all(chunk).is_err() {
            return;
        }
        sent += chunk.len() as u64;
        config.sent.fetch_add(chunk.len() as u64, Ordering::SeqCst);
    }
    let _ = stream.flush();
    let mut rest = Vec::new();
    let _ = reader.read_to_end(&mut rest);
}

/// Points every HTTPS download of this test process at the local server (through the replay rewrite), once.
pub(crate) fn route_to(port: u16) {
    dc_proto::replay::set_endpoint(&format!("http://127.0.0.1:{port}"));
}

fn opt(value: Option<f64>) -> String {
    value.map_or_else(|| "-".to_owned(), |ms| format!("{ms:.0}"))
}

#[test]
#[ignore = "times real files over a paced local server; set GRAVECORD_VOD_BENCH_DIR"]
fn vod_start_bench() {
    let Some(dir) = std::env::var_os("GRAVECORD_VOD_BENCH_DIR").map(PathBuf::from) else {
        eprintln!("GRAVECORD_VOD_BENCH_DIR is not set");
        return;
    };
    let rates: Vec<f64> = std::env::var("GRAVECORD_VOD_BENCH_RATES")
        .unwrap_or_else(|_| "1,5,25".to_owned())
        .split(',')
        .filter_map(|rate| rate.trim().parse().ok())
        .collect();
    let modes: Vec<String> = std::env::var("GRAVECORD_VOD_BENCH_MODES")
        .unwrap_or_else(|_| "range,norange".to_owned())
        .split(',')
        .map(|mode| mode.trim().to_owned())
        .collect();
    let config = ServerConfig::new();
    config.latency_ms.store(40, Ordering::SeqCst);
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .expect("bench folder")
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| name.ends_with(".mp4") || name.ends_with(".webm"))
        .collect();
    names.sort();
    for name in &names {
        let bytes = std::fs::read(dir.join(name)).expect("bench file");
        config
            .files
            .lock()
            .expect("files")
            .insert(name.clone(), Arc::new(bytes));
    }
    let port = serve(Arc::clone(&config));
    route_to(port);
    println!(
        "file,MBps,mode,size_MB,container,codec,backend,first_byte_ms,indexed_ms,decoder_ms,first_picture_ms,shown_ms,audio_ms,downloaded_ms,requests,sent_MB"
    );
    let mut run = 0;
    for name in &names {
        let size = config.files.lock().expect("files")[name].len();
        for &rate in &rates {
            for mode in &modes {
                run += 1;
                config.ranges.store(mode == "range", Ordering::SeqCst);
                config
                    .rate
                    .store((rate * 1_000_000.0) as u64, Ordering::SeqCst);
                config.requests.store(0, Ordering::SeqCst);
                config.sent.store(0, Ordering::SeqCst);
                let mut player = VodPlayer::new(
                    format!("bench:{run}"),
                    format!("https://media.example/{name}"),
                    None,
                );
                player.play(1.0, true);
                let began = Instant::now();
                while player.last_start.is_none() && began.elapsed() < Duration::from_secs(120) {
                    let _ = player.tick();
                    std::thread::sleep(Duration::from_millis(2));
                }
                let (span, timeline) = player.last_start.expect("the start span finished");
                let since = |at: Option<Instant>| {
                    at.map(|at| at.saturating_duration_since(span.asked).as_secs_f64() * 1000.0)
                };
                println!(
                    "{name},{rate},{mode},{:.1},{},{},{},{},{},{},{},{},{},{},{},{:.1}",
                    size as f64 / 1_000_000.0,
                    timeline.container,
                    timeline.codec,
                    timeline.backend,
                    opt(since(timeline.first_byte)),
                    opt(since(timeline.indexed)),
                    opt(since(timeline.decoder_open)),
                    opt(since(timeline.first_picture)),
                    opt(since(span.shown)),
                    opt(since(span.audio)),
                    opt(since(timeline.downloaded)),
                    config.requests.load(Ordering::SeqCst),
                    config.sent.load(Ordering::SeqCst) as f64 / 1_000_000.0,
                );
                drop(player);
                // Let the dropped worker's download stop before the next case shares the line.
                std::thread::sleep(Duration::from_millis(300));
            }
        }
    }
}

#[test]
#[ignore = "measures progressive playback matrix; set GRAVECORD_VOD_MATRIX_DIR"]
fn progressive_playback_matrix() {
    voice_player::set_silent(true);
    let dir = PathBuf::from(
        std::env::var_os("GRAVECORD_VOD_MATRIX_DIR").expect("GRAVECORD_VOD_MATRIX_DIR not set"),
    );
    let cases = [
        "faststart_h264_aac.mp4",
        "moov_end_h264_aac.mp4",
        "two_aac_tracks.mp4",
        "mp4_opus.mp4",
        "fragmented.mp4",
        "iphone_mov.mov",
        "webm_with_cues.webm",
        "webm_no_cues.webm",
        "no_sound.mp4",
    ];
    let config = ServerConfig::new();
    config.rate.store(1_000_000, Ordering::SeqCst);
    config.latency_ms.store(10, Ordering::SeqCst);
    for name in cases {
        let bytes = std::fs::read(dir.join(name)).unwrap_or_else(|e| panic!("read {name}: {e}"));
        config
            .files
            .lock()
            .expect("files")
            .insert(name.to_owned(), Arc::new(bytes));
    }
    let port = serve(Arc::clone(&config));
    route_to(port);
    println!(
        "| Fixture | Mode | Index | AudioMode | VideoScan | FirstFrame(ms) | PlayStart(ms) | AudioReady(ms) | DownloadDone(ms) | Status |"
    );
    println!("|---|---|---|---|---|---:|---:|---:|---:|---|");
    let mut run = 0usize;
    for name in cases {
        for mode in ["range", "norange"] {
            run += 1;
            config.ranges.store(mode == "range", Ordering::SeqCst);
            config.requests.store(0, Ordering::SeqCst);
            config.sent.store(0, Ordering::SeqCst);
            let mut player = VodPlayer::new(
                format!("matrix:{run}:{name}:{mode}"),
                format!("https://media.example/{name}"),
                None,
            );
            let engine = Arc::new(voice_player::Engine::start(true));
            player.test_engine = Some(engine);
            let began = Instant::now();
            player.play(1.0, false);
            let mut first_frame_ms: Option<f64> = None;
            let mut play_start_ms: Option<f64> = None;
            let mut audio_ready_ms: Option<f64> = None;
            let mut download_done_ms: Option<f64> = None;
            let mut status_str = "Ok".to_owned();
            while began.elapsed() < Duration::from_secs(20) {
                let tick = player.tick();
                let now_ms = began.elapsed().as_secs_f64() * 1000.0;
                if first_frame_ms.is_none() && tick.frame.is_some() {
                    first_frame_ms = Some(now_ms);
                }
                if play_start_ms.is_none() && tick.position > 0.05 {
                    play_start_ms = Some(now_ms);
                }
                if audio_ready_ms.is_none() && tick.has_audio {
                    audio_ready_ms = Some(now_ms);
                }
                if download_done_ms.is_none()
                    && let Ok(shared) = player.sync.shared.lock()
                    && let Some(at) = shared.source.as_ref().and_then(|s| s.completed_at())
                {
                    download_done_ms =
                        Some(at.saturating_duration_since(began).as_secs_f64() * 1000.0);
                }
                if let LoadStatus::Failed(err) = &tick.status {
                    status_str = format!("Failed({err})");
                    break;
                }
                let audio_done = player
                    .sync
                    .shared
                    .lock()
                    .is_ok_and(|s| s.audio_done || s.audio.is_some());
                if download_done_ms.is_some()
                    && (play_start_ms.is_some() || began.elapsed() > Duration::from_secs(6))
                    && (audio_done || began.elapsed() > Duration::from_secs(8))
                {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            let timeline = player
                .sync
                .shared
                .lock()
                .map(|s| s.timeline)
                .unwrap_or_default();
            println!(
                "| {name} | {mode} | {} | {} | {} | {} | {} | {} | {} | {status_str} |",
                timeline.index_path,
                timeline.audio_mode,
                timeline.video_scan,
                opt(first_frame_ms),
                opt(play_start_ms),
                opt(audio_ready_ms),
                opt(download_done_ms),
            );
            drop(player);
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// The progressive-playback test fixtures, made with `ffmpeg` in one temp folder that every test run shares: a file
/// already there is used as it is, so only the first run makes them.
pub(crate) fn ffmpeg_fixtures() -> &'static PathBuf {
    static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        // The number goes up when the fixtures change, so a folder of older ones is not used.
        let dir = std::env::temp_dir().join("gravecord-vod-fixtures-1");
        std::fs::create_dir_all(&dir).expect("create fixture temp dir");
        // Written under a name of this process's own and moved into place, so a run beside this one never reads half
        // a file.
        let make = |name: &str, write: &dyn Fn(&Path)| {
            let path = dir.join(name);
            if path.exists() {
                return;
            }
            let (stem, ext) = name.rsplit_once('.').unwrap_or((name, ""));
            let part = dir.join(format!("{stem}.{}.part.{ext}", std::process::id()));
            write(&part);
            if std::fs::rename(&part, &path).is_err() {
                let _ = std::fs::remove_file(&part);
                assert!(path.exists(), "fixture {name} not moved into place");
            }
        };
        let ffmpeg = |args: &[&str], out: &Path| {
            let status = std::process::Command::new("ffmpeg")
                .args(["-y", "-hide_banner", "-loglevel", "error"])
                .args(args)
                .arg(out)
                .status()
                .expect("ffmpeg must be installed to generate VOD test fixtures");
            assert!(status.success(), "ffmpeg failed for args {args:?}");
        };
        let fast = dir.join("faststart_h264_aac.mp4").to_string_lossy().into_owned();
        make("faststart_h264_aac.mp4", &|out| {
            ffmpeg(
                &[
                    "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=30:duration=6",
                    "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=6",
                    "-c:v", "libx264", "-preset", "ultrafast",
                    "-b:v", "3000k", "-minrate", "3000k", "-maxrate", "3000k", "-bufsize", "1500k",
                    "-pix_fmt", "yuv420p", "-g", "30",
                    "-c:a", "aac", "-b:a", "128k",
                    "-movflags", "+faststart",
                ],
                out,
            );
        });
        make("moov_end_h264_aac.mp4", &|out| ffmpeg(&["-i", &fast, "-c", "copy"], out));
        make("two_aac_tracks.mp4", &|out| {
            ffmpeg(
                &[
                    "-i", &fast,
                    "-f", "lavfi", "-i", "sine=frequency=880:sample_rate=48000:duration=6",
                    "-map", "0:v:0", "-map", "0:a:0", "-map", "1:a:0",
                    "-c:v", "copy", "-c:a", "aac", "-b:a", "128k",
                    "-movflags", "+faststart",
                ],
                out,
            );
        });
        make("mp4_opus.mp4", &|out| {
            ffmpeg(
                &[
                    "-i", &fast,
                    "-c:v", "copy", "-c:a", "libopus", "-b:a", "128k", "-strict", "-2",
                    "-movflags", "+faststart",
                ],
                out,
            );
        });
        make("fragmented.mp4", &|out| {
            ffmpeg(
                &[
                    "-i", &fast,
                    "-c", "copy",
                    "-movflags", "+frag_keyframe+empty_moov+default_base_moof",
                ],
                out,
            );
        });
        make("iphone_mov.mov", &|out| ffmpeg(&["-i", &fast, "-c", "copy", "-f", "mov"], out));
        make("webm_with_cues.webm", &|out| {
            ffmpeg(
                &[
                    "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=30:duration=6",
                    "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=6",
                    "-c:v", "libvpx-vp9", "-deadline", "realtime", "-cpu-used", "8",
                    "-b:v", "3000k", "-minrate", "2500k", "-maxrate", "3500k", "-g", "30",
                    "-c:a", "libopus", "-b:a", "128k",
                ],
                out,
            );
        });
        // Streamed WebM without cues or header duration (piped to stdout).
        make("webm_no_cues.webm", &|out| {
            let piped = std::process::Command::new("ffmpeg")
                .args([
                    "-y", "-hide_banner", "-loglevel", "error",
                    "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=30:duration=6",
                    "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=6",
                    "-c:v", "libvpx-vp9", "-deadline", "realtime", "-cpu-used", "8",
                    "-b:v", "3000k", "-minrate", "2500k", "-maxrate", "3500k", "-g", "30",
                    "-c:a", "libopus", "-b:a", "128k",
                    "-f", "webm", "pipe:1",
                ])
                .output()
                .expect("ffmpeg webm pipe");
            assert!(piped.status.success(), "ffmpeg webm_no_cues failed");
            std::fs::write(out, &piped.stdout).expect("write webm_no_cues");
        });
        make("no_sound.mp4", &|out| {
            ffmpeg(&["-i", &fast, "-c:v", "copy", "-an", "-movflags", "+faststart"], out);
        });
        dir
    })
}

#[test]
fn first_enabled_sound_track_skips_disabled_audio_tracks() {
    fn mkbox(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        out.extend_from_slice(kind);
        out.extend_from_slice(body);
        out
    }
    fn trak(handler: &[u8; 4], enabled: bool) -> Vec<u8> {
        let mut tkhd = vec![0u8; 24];
        tkhd[3] = u8::from(enabled);
        let mut hdlr = vec![0u8; 16];
        hdlr[8..12].copy_from_slice(handler);
        let mdia = mkbox(b"mdia", &mkbox(b"hdlr", &hdlr));
        let mut body = mkbox(b"tkhd", &tkhd);
        body.extend_from_slice(&mdia);
        mkbox(b"trak", &body)
    }
    let mut moov_body = trak(b"vide", true);
    moov_body.extend_from_slice(&trak(b"soun", false));
    moov_body.extend_from_slice(&trak(b"soun", true));
    let header = mkbox(b"moov", &moov_body);
    assert_eq!(first_enabled_sound_track(&header), Some(2));
}

#[test]
#[ignore = "requires ffmpeg on PATH"]
fn progressive_playback_starts_before_download_completes_for_every_streamable_format() {
    voice_player::set_silent(true);
    let dir = ffmpeg_fixtures();
    let config = ServerConfig::new();
    config.rate.store(1_000_000, Ordering::SeqCst);
    config.latency_ms.store(10, Ordering::SeqCst);
    // (filename, has_audio, needs_range_for_early_start)
    let cases: &[(&str, bool, bool)] = &[
        ("faststart_h264_aac.mp4", true, false),
        ("moov_end_h264_aac.mp4", true, true),
        ("two_aac_tracks.mp4", true, false),
        ("mp4_opus.mp4", true, false),
        ("fragmented.mp4", true, false),
        ("iphone_mov.mov", true, true),
        ("webm_with_cues.webm", true, false),
        ("webm_no_cues.webm", true, false),
        ("no_sound.mp4", false, false),
    ];
    for &(name, _, _) in cases {
        let bytes = std::fs::read(dir.join(name)).expect("read fixture");
        config
            .files
            .lock()
            .expect("files")
            .insert(name.to_owned(), Arc::new(bytes));
    }
    let port = serve(Arc::clone(&config));
    let mut run = 0usize;
    for &(name, expect_audio, needs_range) in cases {
        let modes: &[bool] = if needs_range { &[true] } else { &[true, false] };
        for &use_range in modes {
            run += 1;
            config.ranges.store(use_range, Ordering::SeqCst);
            let mut player = VodPlayer::new(
                format!("prog:{run}:{name}:{use_range}"),
                format!("http://127.0.0.1:{port}/{name}"),
                None,
            );
            let engine = Arc::new(voice_player::Engine::start(true));
            player.test_engine = Some(engine);
            let began = Instant::now();
            player.play(1.0, false);
            let mut first_frame_before_done = false;
            let mut play_started_before_done = false;
            let mut audio_ready_before_done = !expect_audio;
            while began.elapsed() < Duration::from_secs(10) {
                let tick = player.tick();
                if let LoadStatus::Failed(ref err) = tick.status {
                    panic!("{name} (range={use_range}) failed: {err}");
                }
                let download_done = player
                    .sync
                    .shared
                    .lock()
                    .is_ok_and(|s| s.source.as_ref().is_some_and(|src| src.completed_at().is_some()));
                if tick.frame.is_some() && !download_done {
                    first_frame_before_done = true;
                }
                if tick.position > 0.05 && !download_done {
                    play_started_before_done = true;
                }
                if tick.has_audio && !download_done {
                    audio_ready_before_done = true;
                }
                if first_frame_before_done && play_started_before_done && audio_ready_before_done {
                    break;
                }
                if download_done {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            let timeline = player
                .sync
                .shared
                .lock()
                .map(|s| s.timeline)
                .unwrap_or_default();
            assert!(
                first_frame_before_done,
                "{name} (range={use_range}) did not decode first frame before download finished (timeline={timeline:?})"
            );
            assert!(
                play_started_before_done,
                "{name} (range={use_range}) did not start playing before download finished (timeline={timeline:?})"
            );
            assert!(
                audio_ready_before_done,
                "{name} (range={use_range}) audio was not ready before download finished (timeline={timeline:?})"
            );
            assert_ne!(timeline.audio_mode, "Whole", "{name} (range={use_range}) fell back to Whole audio");
            assert_ne!(timeline.video_scan, "Scan::Whole", "{name} (range={use_range}) fell back to Scan::Whole");
            assert_ne!(
                timeline.video_scan,
                "WebmStartFallbackWhole",
                "{name} (range={use_range}) fell back to WebmStartFallbackWhole"
            );
            drop(player);
        }
    }
}

#[test]
#[ignore = "requires ffmpeg on PATH"]
fn buffering_pauses_at_downloaded_edge_and_resumes_once_buffered_ahead() {
    voice_player::set_silent(true);
    let dir = ffmpeg_fixtures();
    let bytes = std::fs::read(dir.join("faststart_h264_aac.mp4")).expect("read fixture");
    let config = ServerConfig::new();
    config.ranges.store(true, Ordering::SeqCst);
    config.rate.store(4_000_000, Ordering::SeqCst);
    // Stall after ~600 KB (~1.5 s of a 3 Mbps 6 s clip): enough for a first picture from any decoder, the CPU
    // one included, which holds back about 26 frames before its first.
    config.pause_after.store(600_000, Ordering::SeqCst);
    config
        .files
        .lock()
        .expect("files")
        .insert("stall.mp4".to_owned(), Arc::new(bytes));
    let port = serve(Arc::clone(&config));

    let engine = Arc::new(voice_player::Engine::start(true));
    let mut player = VodPlayer::new(
        "video:test-rebuffer",
        format!("http://127.0.0.1:{port}/stall.mp4"),
        None,
    );
    player.test_engine = Some(Arc::clone(&engine));
    player.play(1.0, false);

    // 1. Playback starts while download is paused at 600 KB, then hits the downloaded edge and enters buffering.
    let mut started = false;
    let mut stalled_pos = None;
    let deadline = Instant::now() + Duration::from_secs(6);
    while Instant::now() < deadline {
        let tick = player.tick();
        if let LoadStatus::Failed(ref err) = tick.status {
            panic!("rebuffer test failed: {err}");
        }
        if tick.frame.is_some() && !tick.buffering && tick.position > 0.1 {
            started = true;
        }
        if started && tick.buffering {
            assert!(tick.playing, "buffering keeps playing state active");
            assert!(tick.buffering_since.is_some(), "buffering_since stamped");
            stalled_pos = Some(tick.position);
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let stall_pos = stalled_pos.expect("player must enter buffering at downloaded edge");
    assert!(stall_pos < 2.0, "expected stall near ~1 s, got {stall_pos}");
    // Allow engine thread to apply pause command and verify it paused while stalled.
    std::thread::sleep(Duration::from_millis(30));
    let still_stalled = player.tick();
    assert!(still_stalled.buffering, "stays buffering while download is stalled");
    assert!(
        (still_stalled.position - stall_pos).abs() < 0.05,
        "playhead stays paused while buffering"
    );
    assert!(
        !engine.status().playing,
        "audio engine must pause during buffer stall"
    );

    // 2. Unpause the server: playback must automatically resume once enough seconds ahead are buffered.
    config.pause_after.store(0, Ordering::SeqCst);
    let mut resumed = false;
    let resume_deadline = Instant::now() + Duration::from_secs(6);
    while Instant::now() < resume_deadline {
        let tick = player.tick();
        if !tick.buffering && tick.playing && tick.position > stall_pos + 0.15 {
            resumed = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(resumed, "player must resume automatically once buffered ahead");
    engine.stop();
    drop(player);
}

#[test]
#[ignore = "requires ffmpeg on PATH"]
fn forward_seek_past_download_edge_requests_ranged_bytes_without_waiting_for_middle() {
    voice_player::set_silent(true);
    let dir = ffmpeg_fixtures();
    let bytes = std::fs::read(dir.join("faststart_h264_aac.mp4")).expect("read fixture");
    let config = ServerConfig::new();
    config.ranges.store(true, Ordering::SeqCst);
    // 200 KB/s: full 2.2 MB linear download takes ~11 s, so seeking to 4.5 s (~1.6 MB) must use a Range request.
    config.rate.store(200_000, Ordering::SeqCst);
    config
        .files
        .lock()
        .expect("files")
        .insert("seek.mp4".to_owned(), Arc::new(bytes));
    let port = serve(Arc::clone(&config));

    let engine = Arc::new(voice_player::Engine::start(true));
    let mut player = VodPlayer::new(
        "video:test-range-seek",
        format!("http://127.0.0.1:{port}/seek.mp4"),
        None,
    );
    player.test_engine = Some(Arc::clone(&engine));
    player.play(1.0, false);

    // Wait for first frame so moov is indexed while only ~10% of the file is downloaded.
    let init_deadline = Instant::now() + Duration::from_secs(5);
    let mut ready = false;
    while Instant::now() < init_deadline {
        let tick = player.tick();
        if tick.frame.is_some() {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(ready, "initial frame decoded");

    // Seek forward to 4.5 s (well past the ~0.2 MB downloaded prefix).
    let seek_began = Instant::now();
    player.seek(4.5);
    let mut seek_landed = false;
    while seek_began.elapsed() < Duration::from_secs(5) {
        let tick = player.tick();
        if !player.frame_stale && tick.frame.is_some() && tick.position >= 4.4 {
            seek_landed = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        seek_landed,
        "forward seek past download edge must decode target frame quickly via Range request"
    );
    let elapsed_ms = seek_began.elapsed().as_millis();
    assert!(
        elapsed_ms < 4500,
        "ranged forward seek took too long ({elapsed_ms} ms)"
    );
    let seen = config.ranges_seen.lock().unwrap().clone();
    assert!(
        seen.iter().any(|r| {
            r.strip_prefix("bytes=")
                .and_then(|s| s.split('-').next())
                .and_then(|n| n.parse::<usize>().ok())
                .is_some_and(|start| start > 1_000_000)
        }),
        "expected a Range request starting past 1 MB, saw {seen:?}"
    );
    engine.stop();
    drop(player);
}

#[test]
#[ignore = "requires ffmpeg on PATH"]
fn buffered_bar_follows_downloaded_bytes_across_all_streamable_formats() {
    voice_player::set_silent(true);
    let dir = ffmpeg_fixtures();
    let config = ServerConfig::new();
    config.ranges.store(true, Ordering::SeqCst);
    config.rate.store(1_000_000, Ordering::SeqCst);
    config.latency_ms.store(10, Ordering::SeqCst);
    let cases = [
        "faststart_h264_aac.mp4",
        "moov_end_h264_aac.mp4",
        "two_aac_tracks.mp4",
        "mp4_opus.mp4",
        "fragmented.mp4",
        "iphone_mov.mov",
        "webm_with_cues.webm",
        "webm_no_cues.webm",
        "no_sound.mp4",
    ];
    for name in cases {
        let bytes = std::fs::read(dir.join(name)).expect("read fixture");
        config
            .files
            .lock()
            .expect("files")
            .insert(name.to_owned(), Arc::new(bytes));
    }
    let port = serve(Arc::clone(&config));
    for (idx, name) in cases.iter().enumerate() {
        let mut player = VodPlayer::new(
            format!("buf:{idx}:{name}"),
            format!("http://127.0.0.1:{port}/{name}"),
            None,
        );
        let engine = Arc::new(voice_player::Engine::start(true));
        player.test_engine = Some(Arc::clone(&engine));
        // Load paused so ring fills and stays full while bytes continue arriving.
        player.start_load();
        let began = Instant::now();
        let mut saw_partial = false;
        let mut max_partial = 0.0f64;
        let mut final_buffered = 0.0f64;
        let mut final_duration = 0.0f64;
        let mut prev = 0.0f64;
        while began.elapsed() < Duration::from_secs(12) {
            let tick = player.tick();
            if let LoadStatus::Failed(ref err) = tick.status {
                panic!("{name} failed: {err}");
            }
            assert!(
                tick.buffered_end + 1e-6 >= prev,
                "{name} buffered_end went backwards: {prev} -> {}",
                tick.buffered_end
            );
            prev = tick.buffered_end;
            let (download_done, frac) = player
                .sync
                .shared
                .lock()
                .ok()
                .and_then(|s| {
                    let src = s.source.as_ref()?;
                    Some((src.completed_at().is_some(), src.progress().1))
                })
                .unwrap_or((false, None));
            if !download_done && frac.is_some_and(|f| f > 0.25 && f < 0.85) && tick.buffered_end > 0.5
            {
                saw_partial = true;
                max_partial = max_partial.max(tick.buffered_end);
            }
            if download_done && tick.duration.is_some_and(|d| d > 5.0) {
                final_buffered = tick.buffered_end;
                final_duration = tick.duration.unwrap_or(0.0);
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        assert!(
            saw_partial,
            "{name}: buffered_end did not advance while download was partial (max_partial={max_partial})"
        );
        assert!(
            max_partial < final_duration - 0.3,
            "{name}: partial buffered_end ({max_partial}) prematurely reported full duration ({final_duration})"
        );
        assert!(
            (final_buffered - final_duration).abs() < 0.25,
            "{name}: final buffered_end ({final_buffered}) did not reach duration ({final_duration})"
        );
        engine.stop();
        drop(player);
    }
}

/// Serves the fixture `name` alone from a new local server, as configured; its URL.
fn serve_fixture(name: &str, config: &Arc<ServerConfig>) -> (String, usize) {
    let bytes = std::fs::read(ffmpeg_fixtures().join(name)).expect("read fixture");
    let len = bytes.len();
    config
        .files
        .lock()
        .expect("files")
        .insert(name.to_owned(), Arc::new(bytes));
    let port = serve(Arc::clone(config));
    (format!("http://127.0.0.1:{port}/{name}"), len)
}

fn download_complete(player: &VodPlayer) -> bool {
    player.sync.shared.lock().is_ok_and(|shared| {
        shared
            .source
            .as_ref()
            .is_some_and(|source| source.completed_at().is_some())
    })
}

#[test]
#[ignore = "requires ffmpeg on PATH"]
fn fragmented_mp4_sound_decodes_from_the_fragments_already_in() {
    voice_player::set_silent(true);
    let config = ServerConfig::new();
    let (url, len) = serve_fixture("fragmented.mp4", &config);
    // The download stops at three fifths of the file.
    config.pause_after.store(len as u64 * 3 / 5, Ordering::SeqCst);
    let mut player = VodPlayer::new("video:fmp4-sound", url, None);
    player.start_load();
    let began = Instant::now();
    let mut decoded = 0.0;
    while began.elapsed() < Duration::from_secs(8) && decoded < 2.0 {
        let tick = player.tick();
        if let LoadStatus::Failed(ref err) = tick.status {
            panic!("fragmented.mp4 failed: {err}");
        }
        decoded = player
            .sync
            .shared
            .lock()
            .ok()
            .and_then(|shared| shared.audio.as_ref().map(|clip| clip.seconds()))
            .unwrap_or(0.0);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        decoded >= 2.0,
        "only {decoded} s of sound decoded from the fragments in"
    );
    assert!(!download_complete(&player));
    let timeline = player.sync.shared.lock().map(|s| s.timeline).unwrap();
    assert_eq!(timeline.audio_mode, "Fragments");
    drop(player);
}

#[test]
#[ignore = "requires ffmpeg on PATH"]
fn streams_without_a_length_in_their_header_play_on_past_the_download_edge() {
    voice_player::set_silent(true);
    for name in ["fragmented.mp4", "webm_no_cues.webm"] {
        let config = ServerConfig::new();
        config.rate.store(2_000_000, Ordering::SeqCst);
        let (url, len) = serve_fixture(name, &config);
        config.pause_after.store(len as u64 * 2 / 5, Ordering::SeqCst);
        let engine = Arc::new(voice_player::Engine::start(true));
        let mut player = VodPlayer::new(format!("video:no-length:{name}"), url, None);
        player.test_engine = Some(Arc::clone(&engine));
        player.play(1.0, false);
        // Up to the paused download's edge and a second past it, the length is unknown or the whole file's, and the
        // video does not end.
        let began = Instant::now();
        let mut edge: Option<Instant> = None;
        while began.elapsed() < Duration::from_secs(10)
            && edge.is_none_or(|at| at.elapsed() < Duration::from_secs(1))
        {
            let tick = player.tick();
            if let LoadStatus::Failed(ref err) = tick.status {
                panic!("{name} failed: {err}");
            }
            assert!(!tick.ended, "{name} ended at {} while downloading", tick.position);
            assert!(
                tick.duration.is_none_or(|secs| (secs - 6.0).abs() < 0.3),
                "{name} has a length of {:?} while downloading",
                tick.duration
            );
            if tick.buffering {
                edge.get_or_insert_with(Instant::now);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(edge.is_some(), "{name} did not wait at the download's edge");
        let edge_position = player.tick().position;
        // The rest comes in: it plays on past the edge, to the end of the whole file.
        config.pause_after.store(0, Ordering::SeqCst);
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut ended = None;
        while Instant::now() < deadline {
            let tick = player.tick();
            if tick.ended {
                ended = Some(tick);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let ended = ended.unwrap_or_else(|| panic!("{name} did not end"));
        assert!(
            ended.position > edge_position + 1.0,
            "{name} ended at {} from the edge at {edge_position}",
            ended.position
        );
        assert!(
            ended.duration.is_some_and(|secs| (secs - 6.0).abs() < 0.3),
            "{name} ended with a length of {:?}",
            ended.duration
        );
        engine.stop();
        drop(player);
    }
}

#[test]
#[ignore = "requires ffmpeg on PATH"]
fn a_gap_left_by_a_range_seek_downloads_first_once_playback_reaches_it() {
    voice_player::set_silent(true);
    let config = ServerConfig::new();
    // 200 KB/s: the end of the file after a seek to 4.5 s takes about three seconds.
    config.rate.store(200_000, Ordering::SeqCst);
    let (url, total) = serve_fixture("faststart_h264_aac.mp4", &config);
    let engine = Arc::new(voice_player::Engine::start(true));
    let mut player = VodPlayer::new("video:test-gap-first", url, None);
    player.test_engine = Some(Arc::clone(&engine));
    player.play(1.0, false);
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && player.tick().frame.is_none() {
        std::thread::sleep(Duration::from_millis(10));
    }
    player.seek(4.5);
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut landed = false;
    while Instant::now() < deadline && !landed {
        let tick = player.tick();
        landed = !player.frame_stale && tick.frame.is_some() && tick.position >= 4.4;
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(landed, "the seek to 4.5 s did not land");
    let source = player
        .sync
        .shared
        .lock()
        .unwrap()
        .source
        .clone()
        .expect("source");
    let ranges = source.downloaded_ranges();
    assert!(ranges.len() >= 2, "the seek did not use a range: {ranges:?}");
    let gap = (ranges[0].1, ranges[1].0);
    // Back to the start, and on into the gap while the end of the file still downloads.
    player.seek(0.0);
    let deadline = Instant::now() + Duration::from_secs(6);
    let mut end_in_when_asked = None;
    while Instant::now() < deadline {
        let tick = player.tick();
        if let LoadStatus::Failed(ref err) = tick.status {
            panic!("gap test failed: {err}");
        }
        let asked = config.ranges_seen.lock().unwrap().iter().any(|range| {
            range
                .strip_prefix("bytes=")
                .and_then(|spec| spec.split('-').next())
                .and_then(|start| start.parse::<usize>().ok())
                .is_some_and(|start| start >= gap.0 && start < gap.1)
        });
        if asked {
            end_in_when_asked = Some(
                source
                    .downloaded_ranges()
                    .last()
                    .is_some_and(|&(_, end)| end >= total),
            );
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        end_in_when_asked,
        Some(false),
        "the gap was not asked for before the end of the file was in (gap {gap:?})"
    );
    engine.stop();
    drop(player);
}

#[test]
#[ignore = "requires ffmpeg on PATH"]
fn a_range_answered_with_the_whole_file_goes_on_downloading_in_order() {
    voice_player::set_silent(true);
    let config = ServerConfig::new();
    config.rate.store(300_000, Ordering::SeqCst);
    let (url, _) = serve_fixture("faststart_h264_aac.mp4", &config);
    let engine = Arc::new(voice_player::Engine::start(true));
    let mut player = VodPlayer::new("video:test-range-refused", url, None);
    player.test_engine = Some(Arc::clone(&engine));
    player.play(1.0, false);
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && player.tick().frame.is_none() {
        std::thread::sleep(Duration::from_millis(10));
    }
    // From here on the server answers every request with the whole file.
    config.ranges.store(false, Ordering::SeqCst);
    config.rate.store(3_000_000, Ordering::SeqCst);
    player.seek(4.5);
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut landed = false;
    while Instant::now() < deadline && !(landed && download_complete(&player)) {
        let tick = player.tick();
        if let LoadStatus::Failed(ref err) = tick.status {
            panic!("a refused range failed the video: {err}");
        }
        landed |= !player.frame_stale && tick.frame.is_some() && tick.position >= 4.4;
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(landed, "the seek did not land");
    assert!(download_complete(&player), "the download did not finish in order");
    engine.stop();
    drop(player);
}
