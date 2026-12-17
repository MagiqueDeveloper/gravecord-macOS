//! A clip from the real encoder's output: the buffer is fed on a simulated clock, a window is cut, written, read back with
//! this crate's reader and decoded with the same decoder the stream viewers use.
use dc_clips::{
    ClipMetadata, SnapshotError, SourceInfo, Track, library, metadata::file_name, mp4, standalone,
};
use dc_media::{decode::Decoder, synthetic::Generator};
use std::fs;
use std::path::PathBuf;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("dc-clips-test-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Twelve seconds of a 10 fps stream with a tone on the stream audio and a quieter one on the voice, on a clock that
/// starts at 1 000 ms. Returns the end time.
fn feed(recorder: &'static dc_clips::Recorder, length_ms: u64, seconds: u64) -> u64 {
    recorder.configure(true, length_ms);
    recorder.announce_source(SourceInfo {
        name: "Test Pattern".into(),
        application_id: None,
    });
    let tap = recorder.attach();
    let mut generator = Generator::new(320, 180, 10, 300_000).unwrap();
    let frames = seconds * 10;
    for index in 0..frames {
        let now = 1_000 + index * 100;
        // A screen encoder makes keyframes only when asked; the share asks every two seconds while clipping.
        let frame = generator
            .next(index % 20 == 0)
            .unwrap()
            .expect("every picture comes out");
        tap.push_video_at(&frame, now);
        // 100 ms of stereo stream audio, and of mono voice except for a quiet second in the middle.
        let tone = |channels: usize, base: u64| -> Vec<f32> {
            (0..4_800 * channels)
                .map(|n| ((((base * 4_800 + (n / channels) as u64) as f32) * 0.05).sin()) * 0.3)
                .collect()
        };
        tap.push_audio_at(Track::Application, &tone(2, index), now);
        if !(5..6).contains(&(index / 10)) {
            tap.push_audio_at(Track::Voice, &tone(1, index), now);
        }
    }
    1_000 + (frames - 1) * 100
}

#[test]
fn a_cut_window_is_written_read_back_and_decoded() {
    let recorder = standalone();
    let end = feed(recorder, 5_000, 12);
    let snapshot = recorder.snapshot_at(end).unwrap();
    // The window starts at the keyframe at or before end - 5 s: whole groups of pictures (a keyframe every two seconds).
    assert!(snapshot.video.samples[0].sync);
    let seconds = snapshot.duration_ms as f64 / 1000.0;
    assert!((5.0..=7.1).contains(&seconds), "window of {seconds} s");

    let dir = scratch("window");
    let id = "00000000-0000-4000-8000-000000000001";
    let path = dir.join(file_name("Test Pattern", id));
    let mut meta = ClipMetadata::new_manual(
        id.into(),
        1_700_000_000_000,
        "Test Pattern".into(),
        vec!["1".into()],
    );
    meta.thumbnail = "data:image/jpeg;base64,AAAA".into();
    let size = snapshot.write(&path, &mut meta).unwrap();
    assert_eq!(size, fs::metadata(&path).unwrap().len());
    assert_eq!(meta.length, snapshot.duration_ms);
    assert!(!path.with_extension("mp4.part").exists());

    let mut file = fs::File::open(&path).unwrap();
    let info = mp4::read_info(&mut file).unwrap();
    let video = info.video.clone().unwrap();
    assert_eq!(video.codec, *b"avc1");
    assert_eq!((video.width, video.height), (320, 180));
    assert_eq!(video.samples as usize, snapshot.video.samples.len());
    assert!(video.sync_samples >= 2);
    assert_eq!(
        info.duration_ms,
        snapshot
            .duration_ms
            .max(info.audio.iter().map(|a| a.duration_ms).max().unwrap_or(0))
    );
    // Two audio tracks, 20 ms packets, close to the video's length.
    let names: Vec<&str> = info.audio.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, ["application", "voice"]);
    for audio in &info.audio {
        assert_eq!(audio.codec, *b"Opus");
        let drift = audio.duration_ms as i64 - snapshot.duration_ms as i64;
        assert!(drift.abs() <= 300, "{} drifts {drift} ms", audio.name);
    }
    assert_eq!(info.audio[0].channels, 2);
    assert_eq!(info.audio[1].channels, 1);
    let stored = ClipMetadata::parse(&info.metadata.clone().unwrap()).unwrap();
    assert_eq!(stored, meta);
    assert_eq!(stored.length, snapshot.duration_ms);

    // The pictures decode: the first sample is a keyframe, and every sample gives a picture of the right size.
    let units = mp4::read_video_units(&mut file).unwrap();
    assert_eq!(units.len(), video.samples as usize);
    let mut decoder = Decoder::software().unwrap();
    let mut pictures = 0;
    for unit in &units {
        if let Ok(Some(picture)) = decoder.decode(unit) {
            assert_eq!((picture.width, picture.height), (320, 180));
            pictures += 1;
        }
    }
    assert!(
        pictures + 2 >= units.len(),
        "{pictures} of {} decoded",
        units.len()
    );

    // The library loads the directory back.
    let clips = library::load_directory(&dir);
    assert_eq!(clips.len(), 1);
    assert_eq!(clips[0].meta, meta);
    assert_eq!(clips[0].size_bytes, size);
    assert_eq!(clips[0].filepath, path);
    // For an outside check (ffprobe): keep a copy when asked to.
    if let Some(keep) = std::env::var_os("DC_CLIPS_KEEP") {
        fs::copy(&path, keep).unwrap();
    }
    fs::remove_dir_all(&dir).unwrap();
    recorder.configure(false, 5_000);
}

fn save_metadata() -> ClipMetadata {
    ClipMetadata::new_manual(
        "00000000-0000-4000-8000-000000000074".into(),
        1_700_000_000_000,
        "Pattern".into(),
        vec!["1".into()],
    )
}

#[test]
fn overlapping_saves_reuse_only_persisted_samples_and_keep_the_output_identical() {
    let recorder = standalone();
    let end = feed(recorder, 10_000, 8);
    let dir = scratch("overlap");
    let path = dir.join("first.mp4");
    let initial = recorder.held();
    let mut meta = save_metadata();
    let expected = {
        let whole = recorder.snapshot_at(end).unwrap();
        meta.length = whole.duration_ms;
        let mut bytes = Vec::new();
        mp4::write(
            &mut bytes,
            &whole.video,
            &whole.audio,
            meta.to_json().as_bytes(),
        )
        .unwrap();
        bytes
    };
    let earlier = recorder.snapshot_at(end - 3_000).unwrap();
    let thumbnail = earlier.first_keyframe.clone();
    earlier.write(&path, &mut meta).unwrap();
    drop(earlier);
    let partial = recorder.held();
    assert!(partial.0 < initial.0 && partial.0 > 0);
    assert_eq!((initial.1, initial.2), (partial.1, partial.2));

    // A rename or an edit replacing the file at its original path cannot
    // change the old samples that a subsequent, longer window still needs.
    let moved = dir.join("renamed.mp4");
    fs::rename(&path, &moved).unwrap();
    fs::write(&path, b"different content").unwrap();
    let second = dir.join("second.mp4");
    let next = recorder.snapshot_at(end).unwrap();
    assert!(dc_media::h264::is_keyframe(&next.first_keyframe));
    assert_eq!(next.first_keyframe, thumbnail);
    next.write(&second, &mut meta).unwrap();
    drop(next);
    assert_eq!(fs::read(&second).unwrap(), expected);
    assert_eq!(recorder.held().0, 0);
    fs::remove_file(&moved).unwrap();
    fs::remove_file(&path).unwrap();
    // A saved snapshot still owns its handles even if the original path
    // is removed and the live buffer has been turned off.
    let pending = recorder.snapshot_at(end).unwrap();
    recorder.configure(false, 10_000);
    assert_eq!(recorder.held(), (0, 0, 0));
    fs::remove_file(second).unwrap();
    pending.write(&path, &mut meta).unwrap();
    drop(pending);
    assert_eq!(fs::read(&path).unwrap(), expected);
    fs::remove_file(path).unwrap();
    fs::remove_dir(dir).unwrap();
}

#[test]
fn a_shorter_window_starts_from_the_correct_saved_keyframe_after_eviction() {
    let recorder = standalone();
    let end = feed(recorder, 10_000, 8);
    let dir = scratch("saved-sync");
    let path = dir.join("source.mp4");
    let first = recorder.snapshot_at(end).unwrap();
    let mut meta = save_metadata();
    recorder.configure(true, 3_000);
    let shorter = recorder.snapshot_at(end).unwrap();
    assert!(shorter.start_ms > first.start_ms);
    first.write(&path, &mut meta).unwrap();
    drop(first);
    assert_eq!(recorder.held().0, 0);
    let new = recorder.snapshot_at(end).unwrap();
    assert_eq!(new.first_keyframe, shorter.first_keyframe);
    assert_eq!(new.duration_ms, shorter.duration_ms);
    assert_eq!(new.start_ms, shorter.start_ms);
    drop(new);
    recorder.configure(false, 3_000);
    fs::remove_file(path).unwrap();
    fs::remove_dir(dir).unwrap();
}

#[test]
fn saving_only_keyframes_releases_their_payload_and_keeps_new_capture_in_ram() {
    let recorder = standalone();
    recorder.configure(true, 1_000);
    let tap = recorder.attach();
    let mut source = dc_media::synthetic::Generator::new(320, 180, 10, 300_000).unwrap();
    for n in 0..5 {
        let mut frame = source.next(true).unwrap().unwrap();
        assert!(frame.keyframe);
        frame.timestamp = n * 9_000;
        tap.push_video_at(&frame, 1_000 + u64::from(n) * 100);
    }
    let dir = scratch("all-sync");
    let path = dir.join("clip.mp4");
    let before = recorder.snapshot_at(1_400).unwrap();
    let start_picture = before.first_keyframe.clone();
    let mut metadata = save_metadata();
    before.write(&path, &mut metadata).unwrap();
    drop(before);
    assert_eq!(recorder.held().0, 0);
    assert!(recorder.is_ready());
    assert_eq!(
        recorder.snapshot_at(1_400).unwrap().first_keyframe,
        start_picture
    );
    let mut added = source.next(true).unwrap().unwrap();
    added.timestamp = 45_000;
    tap.push_video_at(&added, 1_500);
    let expected = mp4::to_length_prefixed(&added.data).len();
    assert_eq!(recorder.held().0, expected);
    let second = recorder.snapshot_at(1_500).unwrap();
    assert_eq!(second.video.samples.len(), 6);
    assert_eq!(second.first_keyframe, start_picture);
    drop(second);
    added.timestamp = 135_000;
    tap.push_video_at(&added, 2_500);
    assert_eq!(recorder.held().0, expected * 2);
    assert_eq!(recorder.snapshot_at(2_500).unwrap().video.samples.len(), 2);
    tap.finish();
    assert_eq!(recorder.held().0, 0);
    fs::remove_file(path).unwrap();
    fs::remove_dir(dir).unwrap();
}

#[test]
fn a_late_or_failed_save_cannot_evict_the_new_recording() {
    let recorder = standalone();
    let end = feed(recorder, 10_000, 3);
    let first = recorder.snapshot_at(end).unwrap();
    let dir = scratch("stale");
    let before = recorder.held();
    let mut meta = save_metadata();
    let file = dir.join("occupied");
    fs::write(&file, b"not a directory").unwrap();
    assert!(first.write(&file.join("failed.mp4"), &mut meta).is_err());
    assert_eq!(recorder.held(), before);
    // Exact same timestamps and picture contents on a fresh capture.
    recorder.configure(false, 10_000);
    feed(recorder, 10_000, 3);
    let fresh = recorder.held();
    let path = dir.join("old.mp4");
    first.write(&path, &mut meta).unwrap();
    assert_eq!(recorder.held(), fresh);
    recorder.configure(false, 10_000);
    fs::remove_file(path).unwrap();
    fs::remove_file(file).unwrap();
    fs::remove_dir(dir).unwrap();
}

#[test]
fn external_changes_cannot_silently_corrupt_an_overlapping_clip() {
    let recorder = standalone();
    let end = feed(recorder, 10_000, 3);
    let dir = scratch("in-place-change");
    let path = dir.join("source.mp4");
    let mut meta = save_metadata();
    recorder
        .snapshot_at(end)
        .unwrap()
        .write(&path, &mut meta)
        .unwrap();
    let index = mp4::read_video_index(&mut fs::File::open(&path).unwrap()).unwrap();
    let delta = index
        .samples
        .iter()
        .find(|s| !s.sync && s.size > 0)
        .unwrap();
    let mut bytes = fs::read(&path).unwrap();
    bytes[delta.offset as usize] ^= 1;
    fs::write(&path, &bytes).unwrap();
    let copy = dir.join("next.mp4");
    let result = recorder.snapshot_at(end).unwrap().write(&copy, &mut meta);
    assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::InvalidData);
    assert!(!copy.exists() && !copy.with_extension("mp4.part").exists());
    // Corrupt the initial keyframe too. Even the thumbnail must be
    // validated and must not silently use the altered picture.
    let first = &index.samples[0];
    assert!(first.sync && first.size > 0);
    bytes[first.offset as usize] ^= 1;
    fs::write(&path, &bytes).unwrap();
    assert_eq!(
        recorder.snapshot_at(end).err(),
        Some(SnapshotError::SavedFrameUnavailable)
    );
    recorder.configure(false, 10_000);
    fs::remove_file(path).unwrap();
    fs::remove_dir(dir).unwrap();
}

#[test]
fn streaming_export_matches_resident_trim_through_rename_and_audio_mix() {
    let recorder = standalone();
    let end = feed(recorder, 10_000, 5);
    let dir = scratch("indexed-cut");
    let source = dir.join("source.mp4");
    let mut meta = save_metadata();
    recorder
        .snapshot_at(end)
        .unwrap()
        .write(&source, &mut meta)
        .unwrap();
    recorder.configure(false, 10_000);
    let original = mp4::read_clip(&mut fs::File::open(&source).unwrap()).unwrap();
    let indexed = mp4::read_for_export(fs::File::open(&source).unwrap()).unwrap();
    assert!(indexed.metadata.is_none());
    assert_eq!(original.video_starts_ms(), indexed.video_starts_ms());
    let moved = dir.join("moved.mp4");
    fs::rename(&source, &moved).unwrap();
    fs::write(&source, b"different content").unwrap();

    for (start, stop, mix) in [(0, 6000, false), (2351, 2968, true), (1027, 4139, false)] {
        let mut a = original.trimmed(start, stop).unwrap();
        let mut b = indexed.trimmed(start, stop).unwrap();
        assert_eq!(a.video_starts_ms(), b.video_starts_ms());
        if mix {
            a.fold_audio_to_single_stereo();
            b.fold_audio_to_single_stereo();
        }
        let mut expected = Vec::new();
        let mut actual = Vec::new();
        a.write(&mut expected, &[]).unwrap();
        b.write(&mut actual, &[]).unwrap();
        assert!(expected == actual);
    }
    assert!(indexed.trimmed(0, 0).is_none());
    fs::OpenOptions::new()
        .write(true)
        .open(&moved)
        .unwrap()
        .set_len(0)
        .unwrap();
    assert!(indexed.write(&mut std::io::sink(), &[]).is_err());
    drop(indexed);
    fs::remove_file(source).unwrap();
    fs::remove_file(moved).unwrap();
    fs::remove_dir(dir).unwrap();
}

#[test]
fn the_buffer_never_holds_much_more_than_the_clip_length() {
    let recorder = standalone();
    feed(recorder, 5_000, 12);
    let (bytes, application, voice) = recorder.held();
    assert!(bytes > 0);
    // Audio is kept for the length plus the slack, 20 ms a packet.
    assert!(
        application <= (5_000 + 4_000) / 20 + 5,
        "{application} packets"
    );
    assert!(voice <= (5_000 + 4_000) / 20 + 5, "{voice} packets");
    recorder.configure(false, 5_000);
}

#[test]
fn a_short_stream_gives_a_short_clip_and_a_quiet_voice_is_silence_not_a_shorter_track() {
    let recorder = standalone();
    let end = feed(recorder, 30_000, 8);
    let snapshot = recorder.snapshot_at(end).unwrap();
    // Everything from the first keyframe: all eight seconds.
    assert!((7.8..=8.1).contains(&(snapshot.duration_ms as f64 / 1000.0)));
    let voice = snapshot
        .audio
        .iter()
        .find(|track| track.name == "voice")
        .unwrap();
    // The second without voice is filled, so the voice track is as long as the video (within a packet or two).
    let voice_ms = voice.packets.len() as u64 * 20;
    assert!(
        voice_ms.abs_diff(snapshot.duration_ms) <= 100,
        "{voice_ms} vs {}",
        snapshot.duration_ms
    );
    recorder.configure(false, 30_000);
}

#[test]
fn no_source_means_no_clip() {
    let recorder = standalone();
    recorder.configure(true, 30_000);
    assert_eq!(
        recorder.snapshot_at(10).err(),
        Some(SnapshotError::NoSource)
    );
}

/// Reads the clip files in `DC_CLIPS_CHECK_DIR` with this crate's loader and prints what they say: a way to check a clip
/// written by the app itself (for example from a harness run).
#[test]
#[ignore = "needs DC_CLIPS_CHECK_DIR"]
fn reads_the_clips_of_a_folder() {
    let dir = std::env::var_os("DC_CLIPS_CHECK_DIR").expect("DC_CLIPS_CHECK_DIR");
    let clips = library::load_directory(std::path::Path::new(&dir));
    assert!(!clips.is_empty());
    for clip in clips {
        let mut file = fs::File::open(&clip.filepath).unwrap();
        let info = mp4::read_info(&mut file).unwrap();
        let units = mp4::read_video_units(&mut file).unwrap();
        let video = info.video.unwrap();
        println!(
            "CHECK {} bytes, {} ms, video {}x{} {} samples ({} sync), audio {:?}, length in metadata {} ms, name {}",
            info.size,
            info.duration_ms,
            video.width,
            video.height,
            video.samples,
            video.sync_samples,
            info.audio
                .iter()
                .map(|a| (a.name.clone(), a.samples, a.channels))
                .collect::<Vec<_>>(),
            clip.meta.length,
            clip.filepath.file_name().unwrap().to_string_lossy()
        );
        assert_eq!(units.len(), video.samples as usize);
        let mut decoder = Decoder::software().unwrap();
        let decoded = units
            .iter()
            .filter(|unit| matches!(decoder.decode(unit), Ok(Some(_))))
            .count();
        println!("CHECK decoded {decoded} of {} pictures", units.len());
    }
}

#[test]
fn a_clip_is_read_back_whole_trimmed_and_its_document_replaced() {
    let recorder = standalone();
    let end = feed(recorder, 8_000, 12);
    let snapshot = recorder.snapshot_at(end).unwrap();
    let dir = scratch("edit");
    let id = "00000000-0000-4000-8000-000000000002";
    let path = dir.join(file_name("Test Pattern", id));
    let mut meta = ClipMetadata::new_manual(id.into(), 1, "Test Pattern".into(), vec![]);
    snapshot.write(&path, &mut meta).unwrap();

    let whole = mp4::read_clip(&mut fs::File::open(&path).unwrap()).unwrap();
    assert_eq!(whole.video.samples.len(), snapshot.video.samples.len());
    assert_eq!(whole.audio.len(), 2);
    assert_eq!(whole.audio[0].name, "application");
    assert_eq!(whole.audio[1].name, "voice");
    assert_eq!(whole.audio[0].channels, 2);
    assert_eq!(whole.audio[1].channels, 1);
    let (starts, length) = whole.video_starts_ms();
    assert_eq!(starts.len(), whole.video.samples.len());
    assert!(length.abs_diff(snapshot.duration_ms) <= 1);

    // A trim from 3 s to 6 s starts at a keyframe at or before 3 s and ends with the last picture before 6 s.
    let cut = whole.trimmed(3_000, 6_000).unwrap();
    assert!(cut.video.samples[0].sync);
    let (cut_starts, cut_length) = cut.video_starts_ms();
    assert!((3_000..=5_100).contains(&cut_length), "{cut_length}");
    assert_eq!(cut_starts[0], 0);
    let first = starts
        .iter()
        .enumerate()
        .rfind(|(i, s)| **s <= 3_000 && whole.video.samples[*i].sync)
        .unwrap()
        .0;
    assert_eq!(
        cut.video.samples.len(),
        starts.iter().rposition(|s| *s < 6_000).unwrap() - first + 1
    );
    assert!(
        cut.audio[0].packets.len() as u64 * 20 >= cut_length - 20
            && cut.audio[0].packets.len() as u64 * 20 <= cut_length + 40
    );

    // The trimmed copy is a clip file of its own: it reads back and decodes.
    let copy = dir.join("copy.mp4");
    let mut out = std::io::BufWriter::new(fs::File::create(&copy).unwrap());
    cut.write(&mut out, meta.to_json().as_bytes()).unwrap();
    drop(out);
    let units = mp4::read_video_units(&mut fs::File::open(&copy).unwrap()).unwrap();
    assert_eq!(units.len(), cut.video.samples.len());
    let mut decoder = Decoder::software().unwrap();
    let mut pictures = 0;
    for unit in &units {
        if decoder.decode(unit).unwrap().is_some() {
            pictures += 1;
        }
    }
    assert!(pictures > 0);

    // Switching an audio track off leaves the other one.
    let mut quiet = mp4::read_clip(&mut fs::File::open(&copy).unwrap()).unwrap();
    quiet.keep_audio(&["voice"]);
    assert_eq!(quiet.audio.len(), 1);
    assert_eq!(quiet.audio[0].name, "voice");

    // Replacing the document keeps the picture and sound and swaps the metadata.
    let before = fs::read(&path).unwrap();
    let mut renamed = meta.clone();
    renamed.name = Some("My best round".into());
    mp4::replace_metadata(&path, renamed.to_json().as_bytes()).unwrap();
    let loaded = library::load_file(&path).unwrap();
    assert_eq!(loaded.meta.name.as_deref(), Some("My best round"));
    let after = mp4::read_clip(&mut fs::File::open(&path).unwrap()).unwrap();
    assert_eq!(after.video.samples.len(), whole.video.samples.len());
    assert_eq!(after.audio[0].packets, whole.audio[0].packets);
    // Everything before the document is byte for byte what it was.
    let kept = before.len() - (8 + 16 + meta.to_json().len());
    assert_eq!(&before[..kept], &fs::read(&path).unwrap()[..kept]);
    assert!(!path.with_extension("mp4.part").exists());
}

#[test]
fn official_and_legacy_uuid_round_trip_and_non_opus_audio_is_skipped() {
    let recorder = standalone();
    let end = feed(recorder, 4_000, 3);
    let snapshot = recorder.snapshot_at(end).unwrap();
    let dir = scratch("uuid-and-audio");
    let id = "00000000-0000-4000-8000-000000000009";
    let path = dir.join(file_name("Uuid Test", id));
    let mut meta = ClipMetadata::new_manual(id.into(), 1, "Uuid Test".into(), vec![]);
    snapshot.write(&path, &mut meta).unwrap();

    // Written clip uses the official 16-byte metadata UUID at the final uuid box.
    let bytes = fs::read(&path).unwrap();
    let uuid_pos = bytes
        .windows(4 + 16)
        .rposition(|w| &w[..4] == b"uuid")
        .expect("uuid box");
    assert_eq!(&bytes[uuid_pos + 4..uuid_pos + 20], &mp4::METADATA_UUID);

    // Mutate to legacy UUID: read_info and replace_metadata still accept it and upgrade on replace.
    let mut legacy_bytes = bytes.clone();
    legacy_bytes[uuid_pos + 4..uuid_pos + 20].copy_from_slice(&mp4::LEGACY_METADATA_UUID);
    let legacy_path = dir.join("legacy.mp4");
    fs::write(&legacy_path, &legacy_bytes).unwrap();
    let legacy_info = mp4::read_info(&mut fs::File::open(&legacy_path).unwrap()).unwrap();
    assert!(legacy_info.metadata.is_some());
    mp4::replace_metadata(&legacy_path, meta.to_json().as_bytes()).unwrap();
    let upgraded_bytes = fs::read(&legacy_path).unwrap();
    assert_eq!(
        &upgraded_bytes[uuid_pos + 4..uuid_pos + 20],
        &mp4::METADATA_UUID
    );

    // Mutate all Opus sample-entry fourccs to mp4a: read_clip skips them without failing and keeps video.
    let mut aac_bytes = bytes;
    let mut patched = 0;
    for i in 0..aac_bytes.len().saturating_sub(4) {
        if &aac_bytes[i..i + 4] == b"Opus" {
            aac_bytes[i..i + 4].copy_from_slice(b"mp4a");
            patched += 1;
        }
    }
    assert_eq!(patched, 2);
    let aac_path = dir.join("aac.mp4");
    fs::write(&aac_path, &aac_bytes).unwrap();
    let clip = mp4::read_clip(&mut fs::File::open(&aac_path).unwrap()).unwrap();
    assert!(clip.audio.is_empty());
    assert_eq!(clip.video.samples.len(), snapshot.video.samples.len());
}

#[test]
fn voice_pushed_into_live_recorder_produces_due_trigger_and_saved_auto_clip() {
    let recorder = standalone();
    recorder.configure(true, 30_000);
    recorder.set_autoclip_enabled(true);
    recorder.announce_source(SourceInfo {
        name: "AutoClip Game".into(),
        application_id: Some("999000111".into()),
    });
    let tap = recorder.attach_stream();
    let mut generator = Generator::new(320, 180, 10, 300_000).unwrap();

    // Deterministic band-shaped speech-like 20 ms frame generator (no microphone or audio output).
    let mut seed = 0x1234_5678_9ABC_DEF1u64;
    let mut next_speech = |target_rms: f32| -> [f32; 960] {
        let mut out = [0.0f32; 960];
        let mut lp = 0.0f32;
        let mut sum_sq = 0.0f64;
        for (i, sample) in out.iter_mut().enumerate() {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let white = ((seed >> 40) as f32 / ((1u32 << 23) as f32)) - 1.0;
            lp = lp * 0.72 + white * 0.28;
            let pitch = (i as f32 * std::f32::consts::TAU * 150.0 / 48_000.0).sin() * 0.35 + 0.65;
            let v = lp * pitch;
            *sample = v;
            sum_sq += f64::from(v) * f64::from(v);
        }
        let rms = (sum_sq / 960.0).sqrt() as f32;
        if rms > 1e-6 {
            let scale = target_rms / rms;
            for sample in &mut out {
                *sample = (*sample * scale).clamp(-1.0, 1.0);
            }
        }
        out
    };

    // Simulate 25 seconds of live stream (video at 10 fps, voice in 20 ms frames):
    // 1..7 s: normal syllable-modulated speech (~0.065 RMS, AGC2-like)
    // 8.3..10.1 s: realistic shout (~0.175 RMS) with a 200 ms breath pause at 9.1..9.3 s
    // 10.1..25 s: silence (no voice frames pushed, simulating closed VAD gate) while video continues.
    let mut trigger = None;
    let mut trigger_at = 0u64;
    for tick in 0..250u64 {
        let now = 1_000 + tick * 100;
        let frame = generator
            .next(tick.is_multiple_of(20))
            .unwrap()
            .expect("synthetic frame");
        tap.push_video_at(&frame, now);

        for sub in 0..5u64 {
            let voice_t = now + sub * 20;
            if (1_000..7_000).contains(&voice_t) {
                let phase = (voice_t - 1_000) % 260;
                if phase < 180 {
                    let pcm = next_speech(0.065);
                    recorder.push_user_voice_at(42, &pcm, voice_t);
                }
            } else if (8_300..9_100).contains(&voice_t) || (9_300..10_100).contains(&voice_t) {
                let pcm = next_speech(0.175);
                recorder.push_user_voice_at(42, &pcm, voice_t);
            }
        }

        // Poll at 1 Hz just like `clips_poll_autoclip`.
        if tick.is_multiple_of(10)
            && trigger.is_none()
            && let Some(due) = recorder.take_due_autoclip_at(now)
        {
            trigger = Some(due);
            trigger_at = now;
            break;
        }
    }

    let trigger = trigger.expect("shout through Recorder must produce a due auto-clip trigger");
    assert_eq!(trigger.kind, dc_clips::SignalKind::Shouting);
    assert_eq!(trigger.user_id, Some(42));
    assert!(
        trigger_at >= 19_000,
        "must wait for the 10-second post-trigger window (fired at {trigger_at} ms)"
    );

    // Cut snapshot and write the clip file marked `auto`, just like `engine::run_save`.
    let snapshot = recorder.snapshot_at(trigger_at).expect("live buffer snapshot");
    let dir = scratch("autoclip-e2e");
    let id = "00000000-0000-4000-8000-0000000000aa";
    let path = dir.join(file_name(&snapshot.source.name, id));
    let mut meta = ClipMetadata::new_manual(
        id.into(),
        1_700_000_000_000,
        snapshot.source.name.clone(),
        vec!["42".into()],
    );
    meta.application_id = snapshot.source.application_id.clone();
    meta.clip_method = "auto".to_owned();
    let decision = trigger.decision_json(snapshot.end_ms);
    meta.timeline = vec![decision.clone()];
    meta.decision = Some(decision);
    meta.audio_events = Some(trigger.audio_events_json(snapshot.start_ms, snapshot.duration_ms));
    let size = snapshot.write(&path, &mut meta).expect("write auto clip mp4");
    assert!(size > 0);

    // Reload via the library reader and confirm every auto-clip marker and track round-trips.
    let loaded = library::load_file(&path).expect("reload saved auto clip");
    assert_eq!(loaded.meta.clip_method, "auto");
    assert_eq!(loaded.meta.application_name, "AutoClip Game");
    assert_eq!(
        loaded
            .meta
            .decision
            .as_ref()
            .and_then(|d| d["signal"]["type"].as_str()),
        Some("shouting")
    );
    assert!(
        loaded
            .meta
            .audio_events
            .as_ref()
            .is_some_and(|events| !events.is_empty())
    );
    let info = mp4::read_info(&mut fs::File::open(&path).unwrap()).unwrap();
    assert!(info.video.is_some());
    assert!(info.audio.iter().any(|track| track.name == "42:voice"));
}
