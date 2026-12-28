use super::*;
use crate::sound::RATE;
use dc_denoise::layers::Linear;

fn f32s(path: String) -> Vec<f32> {
    let bytes = std::fs::read(path).unwrap();
    let values = bytes.as_chunks::<4>().0;
    values.iter().map(|b| f32::from_le_bytes(*b)).collect()
}

/// Runs the network over frames that lie one after another.
fn rows(spotter: &mut Spotter, frames: &[f32], joined: bool) -> Vec<f32> {
    let mut out = Vec::new();
    for (n, chunk) in frames
        .windows(LOOK * BANDS)
        .step_by(STEP * BANDS)
        .enumerate()
    {
        spotter.frames.copy_from_slice(chunk);
        spotter.joined = joined && n > 0;
        spotter.run();
        out.extend_from_slice(&spotter.rows);
    }
    out
}

/// What onnxruntime makes of the published model with the same frames.
#[test]
fn the_network_answers_like_the_published_model() {
    let frames: Vec<f32> = (0..(LOOK + 5 * STEP) * BANDS)
        .map(|n| {
            let (t, b) = ((n / BANDS) as f32, (n % BANDS) as f32);
            -8.0 + 4.0 * (t * 0.21 + b * 0.13).sin() + 2.0 * (t * 0.037 * (b % 7.0) + b).cos()
        })
        .collect();
    let model = [
        -0.13227, -0.22070, 0.08644, -0.11548, -0.06973, -0.36561, -0.18501, 0.26415, 0.23726,
        0.14578, -0.31606, 0.24170, 0.43216, -0.07513, -0.35868, 0.37826, 0.13606, 0.12237,
        -0.18595, 0.20200, 0.10400, -0.19095, -0.04306, 0.40056,
    ];
    for fast in [false, true] {
        for joined in [false, true] {
            let mut spotter = Spotter::new(16_000);
            spotter.fast &= fast;
            let out = rows(&mut spotter, &frames, joined);
            let places = [0, 9, 18, 27, 36, 47].map(|row| [0, 77, 154, 319].map(|n| row * OUT + n));
            for (at, model) in places.as_flattened().iter().zip(model) {
                let ours = out[*at];
                assert!(
                    (ours - model).abs() < 4e-3,
                    "fast {fast}: {ours} against {model}"
                );
            }
        }
    }
}

/// Rows of the network's that say exactly these tokens.
struct Speech {
    /// The joiner's weights, token by token.
    weights: Vec<Vec<f32>>,
}

impl Speech {
    fn new() -> Self {
        let r = &mut Reader(MODEL);
        Net::read(r);
        let joiner = Linear::<64>::read(r, OUT, 500);
        let mut bias = vec![0.0; 500];
        joiner.apply::<false>(&[0.0; OUT], &mut bias);
        let mut weights = vec![vec![0.0; OUT]; 500];
        let mut out = vec![0.0; 500];
        for n in 0..OUT {
            let mut one = [0.0; OUT];
            one[n] = 1.0;
            joiner.apply::<false>(&one, &mut out);
            for token in 0..500 {
                weights[token][n] = out[token] - bias[token];
            }
        }
        Self { weights }
    }

    /// A row that says `token` at `place` of the phrases.
    fn row(&self, phrases: &Phrases, place: usize, token: usize) -> Vec<f32> {
        let most = self.weights[token]
            .iter()
            .fold(0f32, |most, w| most.max(w.abs()));
        let answer = phrases.answer(place);
        let pull = self.weights[token]
            .iter()
            .map(|w| (0.95 * w / most).atanh());
        pull.zip(answer)
            .map(|(pull, answer)| pull - answer)
            .collect()
    }

    /// A row that says `other`, and in which `token` at `place` of the phrases loses `lost`.
    fn unsure(
        &self,
        phrases: &Phrases,
        (place, token): (usize, usize),
        other: usize,
        lost: f32,
    ) -> Vec<f32> {
        let (sure, wrong) = (
            self.row(phrases, place, token),
            self.row(phrases, 0, other),
        );
        let mix = |share: f32| -> Vec<f32> {
            let both = sure.iter().zip(&wrong);
            both.map(|(a, b)| a + share * (b - a)).collect()
        };
        let (mut low, mut high) = (0.0, 1.0);
        for _ in 0..30 {
            let middle = (low + high) / 2.0;
            if phrases.lost(&mix(middle), place, token) < lost {
                low = middle;
            } else {
                high = middle;
            }
        }
        let row = mix(low);
        assert!((phrases.lost(&row, place, token) - lost).abs() < 0.1);
        row
    }
}

/// Every way from the start to an end: the place each token leaves from, the token, and the part it belongs to.
fn ways(phrases: &Phrases) -> Vec<Vec<(usize, usize, usize)>> {
    let mut whole = Vec::new();
    let mut open = vec![(0, Vec::new())];
    while let Some((at, way)) = open.pop() {
        if phrases.ends().contains(&at) {
            whole.push(way);
            continue;
        }
        for &[_, to, token, part] in phrases.arcs().iter().filter(|arc| arc[0] == at) {
            let mut way = way.clone();
            way.push((at, token, part));
            open.push((to, way));
        }
    }
    whole
}

/// The tokens of one phrase, with the place each leaves from.
fn a_phrase(phrases: &Phrases) -> Vec<(usize, usize)> {
    let way = &ways(phrases)[0];
    way.iter().map(|&(place, token, _)| (place, token)).collect()
}

#[test]
fn a_phrase_is_found_and_half_of_it_is_not() {
    let mut spotter = Spotter::new(16_000);
    let speech = Speech::new();
    let way = a_phrase(&spotter.phrases);
    let mut say = |way: &[(usize, usize)]| {
        spotter.left = spotter.phrases.start();
        let mut said = false;
        for (at, &(place, token)) in way.iter().enumerate() {
            spotter.rows[..OUT].copy_from_slice(&speech.row(&spotter.phrases, place, token));
            let now = spotter.step(0);
            assert!(!now || at == way.len() - 1, "before the end");
            said |= now;
        }
        said
    };
    assert!(say(&way));
    assert!(!say(&way[..way.len() / 2]));
    assert!(!say(&way[way.len() / 2..]));
}

/// The name is said without a doubt, once whole and once as "grave". Then comes nothing, or something else, with some
/// likeness to the command.
#[test]
fn the_name_does_not_stand_in_for_the_command() {
    let mut spotter = Spotter::new(16_000);
    let speech = Speech::new();
    let ways = ways(&spotter.phrases);
    for begins in [1, 2] {
        let way = ways.iter().find(|way| way.iter().any(|at| at.2 == begins));
        let way = way.unwrap();
        let name = way.iter().filter(|at| at.2 == 0).count();
        let tokens = way.len() - name;
        // No token, and another one than any of the phrases has.
        let other = (3..500).find(|n| spotter.phrases.arcs().iter().all(|arc| arc[2] != *n));
        for other in [0, other.unwrap()] {
            let mut say = |lost: &dyn Fn(usize) -> f32| {
                spotter.left = spotter.phrases.start();
                let mut said = false;
                for (n, &(place, token, _)) in way.iter().enumerate() {
                    let row = if n < name || lost(n - name) == 0.0 {
                        speech.row(&spotter.phrases, place, token)
                    } else {
                        let lost = lost(n - name);
                        speech.unsure(&spotter.phrases, (place, token), other, lost)
                    };
                    spotter.rows[..OUT].copy_from_slice(&row);
                    said |= spotter.step(0);
                }
                said
            };
            assert!(say(&|_| 0.0), "the phrase itself");
            assert!(say(&|_| 4.0 / tokens as f32), "a bad microphone");
            assert!(!say(&|_| 12.0 / tokens as f32), "all of it is unlikely");
            for n in 0..tokens {
                assert!(!say(&|at| if at == n { 5.5 } else { 0.0 }), "token {n}");
            }
        }
    }
}

#[test]
fn a_second_phrase_counts_after_five_seconds() {
    let mut spotter = Spotter::new(16_000);
    let speech = Speech::new();
    let way = a_phrase(&spotter.phrases);
    // Every chunk says the whole phrase: its tokens, then rows without one.
    let tokens: Vec<f32> = way
        .iter()
        .flat_map(|&(place, token)| speech.row(&spotter.phrases, place, token))
        .collect();
    let chunks = tokens.len().div_ceil(ROWS * OUT);
    let hits: Vec<usize> = (0..60)
        .filter(|n| {
            let part = tokens.chunks(ROWS * OUT).nth(n % chunks).unwrap();
            spotter.rows[..part.len()].copy_from_slice(part);
            spotter.search()
        })
        .collect();
    let apart: Vec<usize> = hits.windows(2).map(|two| two[1] - two[0]).collect();
    assert!(hits.len() >= 2, "{hits:?}");
    assert!(apart.iter().all(|&n| n * ROWS >= PAUSE), "{hits:?}");
    assert!(
        apart.iter().all(|&n| n * ROWS <= PAUSE + 3 * ROWS),
        "{hits:?}"
    );
}

#[test]
fn silence_does_not_run_the_network() {
    let mut spotter = Spotter::new(48_000);
    let hiss: Vec<f32> = (0..48_000 * 3)
        .map(|n| if n % 7 < 3 { 5e-4 } else { -4e-4 })
        .collect();
    assert!(!spotter.hear(&hiss));
    assert!(spotter.rows.iter().all(|&value| value == 0.0));
    let tone: Vec<f32> = (0..48_000).map(|n| 0.1 * (n as f32 * 0.03).sin()).collect();
    spotter.hear(&tone);
    assert!(spotter.joined && spotter.rows.iter().any(|&value| value != 0.0));
    spotter.hear(&hiss);
    assert!(!spotter.joined);
}

#[test]
fn a_broken_sample_is_forgotten() {
    let mut spotter = Spotter::new(16_000);
    let mut sound: Vec<f32> = (0..32_000).map(|n| 0.1 * (n as f32 * 0.1).sin()).collect();
    sound[9_000] = f32::NAN;
    spotter.hear(&sound);
    sound[9_000] = 0.0;
    spotter.hear(&sound);
    assert!(spotter.joined && spotter.rows.iter().all(|value| value.is_finite()));
}

#[test]
fn every_rate_becomes_16_khz() {
    for rate in [8_000, 16_000, 44_100, 48_000, 96_000, 192_000] {
        let mut resampler = Resampler::new(rate);
        let mut out = Vec::new();
        let level = |hertz: f64, resampler: &mut Resampler, out: &mut Vec<f32>| {
            out.clear();
            let turn = std::f64::consts::TAU * hertz / rate as f64;
            let sound: Vec<f32> = (0..rate).map(|n| (turn * n as f64).sin() as f32).collect();
            for part in sound.chunks(441) {
                resampler.push(part, out);
            }
            assert!(out.len().abs_diff(RATE) < 100, "{rate}: {}", out.len());
            let middle = &out[2000..14000];
            (2.0 * middle.iter().map(|s| s * s).sum::<f32>() / middle.len() as f32).sqrt()
        };
        let kept = level(1_000.0, &mut resampler, &mut out);
        assert!((kept - 1.0).abs() < 0.01, "{rate}: {kept}");
        if rate > 20_000 {
            let gone = level(9_500.0, &mut resampler, &mut out);
            assert!(gone < 0.01, "{rate}: {gone}");
        }
    }
}

/// Compares every row with onnxruntime's, from the same frames and from the sound itself (`KEYWORD_REF`: a folder
/// with raw f32 files).
#[test]
#[ignore = "needs KEYWORD_REF"]
fn against_onnxruntime() {
    let folder = std::env::var("KEYWORD_REF").unwrap();
    let read = |name: &str| f32s(format!("{folder}/{name}.f32"));
    let (sound, frames, model) = (read("ref_sound"), read("ref_frames"), read("ref_rows"));
    let mut spotter = Spotter::new(16_000);
    let mut bands = Bands::new();
    let (mut worst, mut worst_at) = (0f32, 0);
    let mut ours = vec![0.0; BANDS];
    for (n, frame) in frames.as_chunks::<BANDS>().0.iter().enumerate().skip(1) {
        bands.frame(&sound[n * HOP - 120..][..FRAME], &mut ours);
        for (a, b) in ours.iter().zip(frame) {
            if (a - b).abs() > worst {
                (worst, worst_at) = ((a - b).abs(), n);
            }
        }
    }
    println!(
        "frames: {} compared, largest difference {worst} at {worst_at}",
        frames.len() / BANDS
    );
    let compare = |what: &str, ours: &[f32]| {
        let rows = ours.len().min(model.len()) / OUT;
        let (mut most, mut sum, mut power) = (0f32, 0f64, 0f64);
        let mut row_worst: Vec<f32> = Vec::new();
        for (a, b) in ours
            .as_chunks::<OUT>()
            .0
            .iter()
            .zip(model.as_chunks::<OUT>().0)
        {
            let mut here = 0f32;
            for (a, b) in a.iter().zip(b) {
                here = here.max((a - b).abs());
                sum += f64::from(a - b).powi(2);
                power += f64::from(*b).powi(2);
            }
            most = most.max(here);
            row_worst.push(here);
        }
        row_worst.sort_by(f32::total_cmp);
        println!(
            "{what}: {rows} rows, largest difference {most:.5}, median row's largest {:.5}, rms {:.6} of rms {:.4}",
            row_worst[rows / 2],
            (sum / (rows * OUT) as f64).sqrt(),
            (power / (rows * OUT) as f64).sqrt()
        );
    };
    compare("same frames", &rows(&mut spotter, &frames, true));
    let mut spotter = Spotter::new(16_000);
    spotter.silent = 0;
    let mut out = Vec::new();
    let mut hits = Vec::new();
    for (n, part) in sound.chunks(STEP * HOP).enumerate() {
        let before = spotter.sound.len() + part.len() >= SOUND;
        if before && !spotter.joined {
            println!("the network starts again at chunk {n}");
        }
        if spotter.hear(part) {
            hits.push(n as f32 * 0.32);
        }
        if before {
            out.extend_from_slice(&spotter.rows);
        }
    }
    compare("from the sound", &out);
    println!("hits at {hits:.1?} s");
}

/// Listens to every sound of `KEYWORD_SET.txt` (a line for each: name, first sample, samples) in the raw f32 file
/// `KEYWORD_SET.f32` with `KEYWORD_RATE` samples a second (16 000), and writes the seconds at which a phrase was heard
/// to `KEYWORD_SET.out`.
#[test]
#[ignore = "measurement; needs KEYWORD_SET"]
fn set() {
    use std::io::{Read, Seek, SeekFrom, Write};
    let set = std::env::var("KEYWORD_SET").unwrap();
    let gain: f32 = std::env::var("KEYWORD_GAIN").map_or(1.0, |gain| gain.parse().unwrap());
    let rate: usize = std::env::var("KEYWORD_RATE").map_or(RATE, |rate| rate.parse().unwrap());
    let list = std::fs::read_to_string(format!("{set}.txt")).unwrap();
    let lines: Vec<&str> = list.lines().collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results = std::sync::Mutex::new(vec![String::new(); lines.len()]);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                let mut file = std::fs::File::open(format!("{set}.f32")).unwrap();
                loop {
                    let n = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(line) = lines.get(n) else { return };
                    let mut words = line.split(' ');
                    let name = words.next().unwrap();
                    let mut number = || words.next().unwrap().parse::<u64>().unwrap();
                    let (first, count) = (number(), number() as usize);
                    let mut bytes = vec![0; count * 4];
                    file.seek(SeekFrom::Start(first * 4)).unwrap();
                    file.read_exact(&mut bytes).unwrap();
                    let sound: Vec<f32> = bytes
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|b| gain * f32::from_le_bytes(*b))
                        .collect();
                    let mut spotter = Spotter::new(rate as u32);
                    let mut heard = String::from(name);
                    for (n, part) in sound.chunks(rate / 100).enumerate() {
                        if spotter.hear(part) {
                            heard += &format!(" {:.2}", (n + 1) as f32 / 100.0);
                        }
                    }
                    results.lock().unwrap()[n] = heard;
                }
            });
        }
    });
    let mut out = std::fs::File::create(format!("{set}.out")).unwrap();
    for line in results.into_inner().unwrap() {
        writeln!(out, "{line}").unwrap();
    }
}

/// The share of a core that listening takes, over the first ten minutes of `KEYWORD_SET.f32` (16 kHz speech), given as
/// a 48 kHz microphone does. Then with five seconds of a quiet room after every five of speech, then the room alone.
#[test]
#[ignore = "measurement; needs KEYWORD_SET"]
fn cost() {
    let sound = f32s(format!("{}.f32", std::env::var("KEYWORD_SET").unwrap()));
    let speech: Vec<f32> = sound[..RATE * 600].iter().flat_map(|s| [*s; 3]).collect();
    // A noise floor of -66 dBFS.
    let room: Vec<f32> = (0..5 * 48_000u32)
        .map(|n| {
            if n.wrapping_mul(2_654_435_761) >> 31 == 0 {
                5e-4
            } else {
                -5e-4
            }
        })
        .collect();
    let paused: Vec<f32> = speech
        .chunks(room.len())
        .step_by(2)
        .flat_map(|part| [part, &room])
        .flatten()
        .copied()
        .collect();
    let quiet = room.repeat(120);
    for (what, sound) in [
        ("speech", speech),
        ("with pauses", paused),
        ("a quiet room", quiet),
    ] {
        for fast in [false, true] {
            let mut best = f64::MAX;
            let mut longest = std::time::Duration::MAX;
            for _ in 0..3 {
                let mut spotter = Spotter::new(48_000);
                spotter.fast &= fast;
                let mut slowest = std::time::Duration::ZERO;
                let started = std::time::Instant::now();
                for part in sound.chunks(480) {
                    let at = std::time::Instant::now();
                    spotter.hear(part);
                    slowest = slowest.max(at.elapsed());
                }
                best = best.min(started.elapsed().as_secs_f64());
                longest = longest.min(slowest);
            }
            let heard = sound.len() as f64 / 48_000.0;
            let share = 100.0 * best / heard;
            println!("{what}, fast {fast}: {share:.3} % of a core, longest {longest:?}");
        }
    }
}
