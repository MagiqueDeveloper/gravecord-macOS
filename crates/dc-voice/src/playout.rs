//! Device-pulled call and watched-stream audio playout.
//!
//! Decrypted RTP packets and roster/mix control commands enter a short bounded ingress queue from `session` and
//! `stream_conn`. The speaker playback callback pulls 10 ms stereo blocks directly through [`PlayoutReader::pull_10ms`]
//! using non-blocking `try_lock`, feeds them through [`Mixer`]/[`NetEq`] with zero heap allocations, publishes active
//! remote talkers lock-free via an `AtomicU64` slot bitmask, and emits 20 ms mono reference frames on an `rtrb` ring for
//! AEC3 (`Processor::render`) and diagnostic recording.

use crate::dave::MAX_PARTICIPANTS;
use crate::mixer::{Mixer, Report, SpeakerStatsSnapshot};
use crate::neteq::{NetEq, OUTPUT_SIZE};
use crate::rtp::MAX_OPUS_PACKET;
use crate::{Frame, Stereo};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, TryLockError};

const INGRESS_PACKET_CAP: usize = 256;
// Sized above Discord's 300-entry `audio_context_settings` table so initial call setup never drops user mixes.
const INGRESS_CONTROL_CAP: usize = 1024;
const RETIRED_DECODER_CAP: usize = 512;
const RENDER_TAP_RING: usize = 32;
const CLIPS_TAP_RING: usize = 32;
const USER_CLIPS_TAP_RING: usize = 128;
const VOICE_AUDIBLE: f32 = 0.002;
const STATS_PUBLISH_INTERVAL_BLOCKS: u64 = 20;

struct PreparedDecoder(Box<NetEq>);

impl std::fmt::Debug for PreparedDecoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PreparedDecoder(..)")
    }
}

/// One Opus RTP payload buffered briefly between network decrypt and the playback pull callback.
pub(crate) struct IngressPacket {
    pub stream_owner: Option<u64>,
    pub ssrc: u32,
    pub sequence: u16,
    pub timestamp: u32,
    pub len: u16,
    pub opus: [u8; MAX_OPUS_PACKET],
}

/// Control messages processed before mixing each 10 ms block. Constructed off-RT so RT never allocates.
#[derive(Debug)]
enum PlayoutControl {
    AnnounceVoice {
        user: u64,
        ssrc: u32,
        decoder: PreparedDecoder,
    },
    RemoveVoice {
        user: u64,
    },
    ClearVoices,
    ResetVoices,
    SetUserMix {
        user: u64,
        volume: f32,
        muted: bool,
    },
    SetUserClips {
        user: u64,
        allow: bool,
    },
    AnnounceStream {
        owner: u64,
        ssrc: u32,
        volume: f32,
        decoder: PreparedDecoder,
    },
    RemoveStream {
        owner: u64,
    },
    ClearStream {
        owner: u64,
    },
    ClearAllStreams,
    SetStreamVolume {
        owner: u64,
        volume: f32,
    },
}

struct PlayoutIngress {
    packets: VecDeque<IngressPacket>,
    controls: VecDeque<PlayoutControl>,
    dropped_packets: u64,
}

impl PlayoutIngress {
    fn new() -> Self {
        Self {
            packets: VecDeque::with_capacity(INGRESS_PACKET_CAP),
            controls: VecDeque::with_capacity(INGRESS_CONTROL_CAP),
            dropped_packets: 0,
        }
    }

    fn push_packet(
        &mut self,
        stream_owner: Option<u64>,
        ssrc: u32,
        sequence: u16,
        timestamp: u32,
        opus: &[u8],
    ) {
        if opus.is_empty() || opus.len() > MAX_OPUS_PACKET {
            return;
        }
        if self.packets.len() >= INGRESS_PACKET_CAP {
            let _ = self.packets.pop_front();
            self.dropped_packets += 1;
        }
        let mut buf = [0u8; MAX_OPUS_PACKET];
        buf[..opus.len()].copy_from_slice(opus);
        self.packets.push_back(IngressPacket {
            stream_owner,
            ssrc,
            sequence,
            timestamp,
            len: opus.len() as u16,
            opus: buf,
        });
    }

    fn push_control(&mut self, control: PlayoutControl) {
        if let PlayoutControl::SetUserMix {
            user,
            volume,
            muted,
        } = control
            && let Some(existing) = self.controls.iter_mut().rev().find(|queued| {
                matches!(queued, PlayoutControl::SetUserMix { user: u, .. } if *u == user)
            })
        {
            *existing = PlayoutControl::SetUserMix {
                user,
                volume,
                muted,
            };
            return;
        }
        if self.controls.len() >= INGRESS_CONTROL_CAP {
            let _ = self.controls.pop_front();
        }
        self.controls.push_back(control);
    }
}

/// Non-RT roster shadow kept in sync with `voice_mixer` so `session` can map SSRC -> user synchronously.
#[derive(Default)]
struct RosterShadow {
    ssrc_to_user: HashMap<u32, u64>,
    user_to_ssrc: HashMap<u64, u32>,
    session_gen: u64,
    stream_gens: HashMap<u64, u64>,
    next_stream_gen: u64,
}

/// Non-allocating snapshot copied periodically off the playback path for telemetry and logging.
#[derive(Clone, Debug)]
pub(crate) struct PlayoutStatsCache {
    pub voice_report: Report,
    pub voice_speakers: Vec<SpeakerStatsSnapshot>,
    pub stream_speakers: Vec<SpeakerStatsSnapshot>,
    pub underruns: u64,
    pub stream_underruns: u64,
    pub dropped_ingress: u64,
}

impl Default for PlayoutStatsCache {
    fn default() -> Self {
        Self {
            voice_report: Report::default(),
            voice_speakers: Vec::with_capacity(MAX_PARTICIPANTS),
            stream_speakers: Vec::with_capacity(MAX_PARTICIPANTS),
            underruns: 0,
            stream_underruns: 0,
            dropped_ingress: 0,
        }
    }
}

struct PlayoutCore {
    voice_mixer: Mixer,
    stream_mixer: Mixer,
    garbage_tx: rtrb::Producer<Box<NetEq>>,
    scratch_packets: VecDeque<IngressPacket>,
    scratch_controls: VecDeque<PlayoutControl>,
    ingress: Arc<Mutex<PlayoutIngress>>,
    sidechain: Arc<AtomicU32>,
    speaking_mask: Arc<AtomicU64>,
    slot_occupied: Arc<AtomicU64>,
    slot_users: Arc<[AtomicU64; MAX_PARTICIPANTS]>,
    render_tap: Option<rtrb::Producer<Frame>>,
    ref_frame: Frame,
    ref_half: usize,
    clips_tap: rtrb::Producer<Frame>,
    user_clips_tap: rtrb::Producer<(u64, Frame)>,
    clips_frame: Frame,
    clips_half: usize,
    clips_half_active: bool,
    loopback_rx: Option<rtrb::Consumer<Stereo>>,
    loopback_frame: Stereo,
    loopback_half: usize,
    loopback_primed: bool,
    blocks_pulled: u64,
    underruns: u64,
    stream_underruns: u64,
    last_playing: bool,
    stats_cache: Arc<Mutex<PlayoutStatsCache>>,
}

impl PlayoutCore {
    fn apply_control(&mut self, control: PlayoutControl) {
        let garbage_tx = &mut self.garbage_tx;
        let mut retire = |old: Box<NetEq>| {
            let _ = garbage_tx.push(old);
        };
        match control {
            PlayoutControl::AnnounceVoice {
                user,
                ssrc,
                decoder,
            } => {
                if let Some(old_slot) = self.voice_mixer.slot_of(user) {
                    let bit = 1u64 << old_slot;
                    self.slot_occupied.fetch_and(!bit, Ordering::Release);
                    self.speaking_mask.fetch_and(!bit, Ordering::Release);
                }
                if self
                    .voice_mixer
                    .announce_prepared(user, ssrc, decoder.0, &mut retire)
                    .is_ok()
                    && let Some(slot) = self.voice_mixer.slot_of(user)
                {
                    let idx = usize::from(slot);
                    if idx < MAX_PARTICIPANTS {
                        self.slot_users[idx].store(user, Ordering::Release);
                        self.slot_occupied.fetch_or(1u64 << slot, Ordering::Release);
                    }
                }
            }
            PlayoutControl::RemoveVoice { user } => {
                if let Some(slot) = self.voice_mixer.slot_of(user) {
                    let bit = 1u64 << slot;
                    self.speaking_mask.fetch_and(!bit, Ordering::Release);
                    self.slot_occupied.fetch_and(!bit, Ordering::Release);
                }
                self.voice_mixer.remove_with(user, retire);
            }
            PlayoutControl::ClearVoices => {
                self.voice_mixer.clear();
                self.speaking_mask.store(0, Ordering::Release);
            }
            PlayoutControl::ResetVoices => {
                self.voice_mixer.remove_all_with(retire);
                self.speaking_mask.store(0, Ordering::Release);
                self.slot_occupied.store(0, Ordering::Release);
            }
            PlayoutControl::SetUserMix {
                user,
                volume,
                muted,
            } => {
                self.voice_mixer.set_user_mix(user, volume, muted);
            }
            PlayoutControl::SetUserClips { user, allow } => {
                self.voice_mixer.set_user_clips(user, allow);
            }
            PlayoutControl::AnnounceStream {
                owner,
                ssrc,
                volume,
                decoder,
            } => {
                let _ = self
                    .stream_mixer
                    .announce_prepared(owner, ssrc, decoder.0, retire);
                self.stream_mixer.set_user_mix(owner, volume, false);
            }
            PlayoutControl::RemoveStream { owner } => {
                self.stream_mixer.remove_with(owner, retire);
            }
            PlayoutControl::ClearStream { owner } => {
                self.stream_mixer.clear_user(owner);
            }
            PlayoutControl::ClearAllStreams => {
                self.stream_mixer.clear();
            }
            PlayoutControl::SetStreamVolume { owner, volume } => {
                self.stream_mixer.set_user_mix(owner, volume, false);
            }
        }
    }

    fn drain_ingress_nonblocking(&mut self) -> Option<u64> {
        let mut ing = match self.ingress.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::WouldBlock) => return None,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
        };
        std::mem::swap(&mut ing.controls, &mut self.scratch_controls);
        std::mem::swap(&mut ing.packets, &mut self.scratch_packets);
        let dropped = ing.dropped_packets;
        drop(ing);

        while let Some(control) = self.scratch_controls.pop_front() {
            self.apply_control(control);
        }
        for packet in self.scratch_packets.drain(..) {
            let payload = &packet.opus[..usize::from(packet.len)];
            if packet.stream_owner.is_some() {
                self.stream_mixer
                    .push(packet.ssrc, packet.sequence, packet.timestamp, payload);
            } else {
                self.voice_mixer
                    .push(packet.ssrc, packet.sequence, packet.timestamp, payload);
            }
        }
        Some(dropped)
    }

    fn publish_stats(&mut self, dropped_ingress: Option<u64>) {
        if let Ok(mut cache) = self.stats_cache.try_lock() {
            self.voice_mixer
                .snapshot_speakers(&mut cache.voice_speakers);
            self.stream_mixer
                .snapshot_speakers(&mut cache.stream_speakers);
            // Counters add up until the call's log takes them (`take_voice_report`): this runs every 200 ms, the log
            // every five seconds, and a plain copy showed only the last 200 ms of each interval.
            let report = self.voice_mixer.report();
            cache.voice_report = Report {
                since: crate::mixer::add(cache.voice_report.since, report.since),
                mix: cache.voice_report.mix.add(report.mix),
                ..report
            };
            cache.underruns = self.underruns;
            cache.stream_underruns = self.stream_underruns;
            if let Some(dropped) = dropped_ingress {
                cache.dropped_ingress = dropped;
            }
        }
    }

    fn push_render_tap(&mut self) {
        if self.ref_half == 0 {
            self.ref_half = 1;
        } else {
            if let Some(tap) = self.render_tap.as_mut() {
                let _ = tap.push(self.ref_frame);
            }
            self.ref_half = 0;
        }
    }

    fn push_clips_tap(&mut self) {
        if self.clips_half == 0 {
            self.clips_half = 1;
        } else {
            if self.clips_half_active && dc_clips::recorder().is_enabled() {
                let _ = self.clips_tap.push(self.clips_frame);
            }
            self.clips_half = 0;
            self.clips_half_active = false;
        }
    }

    fn mix_loopback(&mut self, out: &mut [f32; OUTPUT_SIZE * 2], loopback: bool) {
        let Some(rx) = self.loopback_rx.as_mut() else {
            return;
        };
        if !loopback {
            while rx.pop().is_ok() {}
            self.loopback_half = 0;
            self.loopback_primed = false;
            return;
        }
        if self.loopback_half == 0 {
            if !self.loopback_primed && rx.slots() >= 2 {
                self.loopback_primed = true;
            }
            self.loopback_frame = if self.loopback_primed {
                match rx.pop() {
                    Ok(frame) => frame,
                    Err(_) => {
                        self.loopback_primed = false;
                        [0.0; OUTPUT_SIZE * 4]
                    }
                }
            } else {
                [0.0; OUTPUT_SIZE * 4]
            };
            let src = &self.loopback_frame[..OUTPUT_SIZE * 2];
            for (dst, &sample) in out.iter_mut().zip(src.iter()) {
                *dst = (*dst + sample).clamp(-1.0, 1.0);
            }
            self.loopback_half = 1;
        } else {
            let src = &self.loopback_frame[OUTPUT_SIZE * 2..];
            for (dst, &sample) in out.iter_mut().zip(src.iter()) {
                *dst = (*dst + sample).clamp(-1.0, 1.0);
            }
            self.loopback_half = 0;
        }
    }

    /// Mixes the next 10 ms stereo block (`960` interleaved samples) into `out` with zero heap allocations.
    /// Returns `true` when any voice or watched stream produced unmuted audio.
    fn pull_10ms_with_loopback(
        &mut self,
        out: &mut [f32; OUTPUT_SIZE * 2],
        playing: bool,
        loopback: bool,
    ) -> bool {
        let dropped_ingress = self.drain_ingress_nonblocking();

        if !playing {
            if self.last_playing {
                self.voice_mixer.clear();
                self.stream_mixer.clear();
                self.speaking_mask.store(0, Ordering::Release);
                self.last_playing = false;
            }
            out.fill(0.0);
            self.ref_frame[self.ref_half * OUTPUT_SIZE..(self.ref_half + 1) * OUTPUT_SIZE].fill(0.0);
            self.clips_frame[self.clips_half * OUTPUT_SIZE..(self.clips_half + 1) * OUTPUT_SIZE]
                .fill(0.0);
            self.push_render_tap();
            self.push_clips_tap();
            self.mix_loopback(out, loopback);
            self.blocks_pulled += 1;
            if self
                .blocks_pulled
                .is_multiple_of(STATS_PUBLISH_INTERVAL_BLOCKS)
            {
                self.publish_stats(dropped_ingress);
            }
            return false;
        }
        self.last_playing = true;

        let mut voices = [0.0f32; OUTPUT_SIZE * 2];
        let clips_enabled = dc_clips::recorder().is_enabled();
        let clip_dst =
            &mut self.clips_frame[self.clips_half * OUTPUT_SIZE..(self.clips_half + 1) * OUTPUT_SIZE];
        let (voice_active, clips_active) = if clips_enabled {
            let user_clips_tap = &mut self.user_clips_tap;
            self.voice_mixer.mix_10ms_with_user_clips(
                &mut voices,
                Some(clip_dst),
                self.clips_half,
                true,
                |user, frame| {
                    let _ = user_clips_tap.push((user, *frame));
                },
            )
        } else {
            clip_dst.fill(0.0);
            (self.voice_mixer.mix_10ms(&mut voices), false)
        };
        self.clips_half_active |= clips_active;
        self.speaking_mask
            .store(self.voice_mixer.speaking_mask(), Ordering::Release);

        let mut stream_stereo = [0.0f32; OUTPUT_SIZE * 2];
        let stream_active = self.stream_mixer.mix_10ms(&mut stream_stereo);

        let duck = if voice_active {
            let strength = self.sidechain.load(Ordering::Relaxed).min(100);
            if strength == 0 {
                1.0
            } else {
                let energy: f32 = voices.iter().map(|s| s * s).sum();
                if (energy / voices.len() as f32).sqrt() > VOICE_AUDIBLE {
                    (100 - strength) as f32 / 100.0
                } else {
                    1.0
                }
            }
        } else {
            1.0
        };

        for i in 0..OUTPUT_SIZE {
            let left = (voices[i * 2] + stream_stereo[i * 2] * duck).clamp(-1.0, 1.0);
            let right = (voices[i * 2 + 1] + stream_stereo[i * 2 + 1] * duck).clamp(-1.0, 1.0);
            out[i * 2] = left;
            out[i * 2 + 1] = right;
            self.ref_frame[self.ref_half * OUTPUT_SIZE + i] = (left + right) * 0.5;
        }

        let active = voice_active || stream_active;
        self.push_render_tap();
        self.push_clips_tap();
        self.mix_loopback(out, loopback);

        self.blocks_pulled += 1;
        if self
            .blocks_pulled
            .is_multiple_of(STATS_PUBLISH_INTERVAL_BLOCKS)
        {
            self.publish_stats(dropped_ingress);
        }
        active
    }
}

/// Handle passed directly into `audio::Playback` for OS callback pulls.
pub(crate) struct PlayoutReader {
    core: Arc<Mutex<PlayoutCore>>,
    contention_underruns: Arc<AtomicU64>,
}

impl PlayoutReader {
    /// Pulls 10 ms (`480` stereo pairs) non-blockingly for the speaker callback.
    #[cfg(test)]
    pub(crate) fn pull_10ms(&mut self, out: &mut [f32; OUTPUT_SIZE * 2], playing: bool) -> bool {
        self.pull_10ms_with_loopback(out, playing, false)
    }

    pub(crate) fn pull_10ms_with_loopback(
        &mut self,
        out: &mut [f32; OUTPUT_SIZE * 2],
        playing: bool,
        loopback: bool,
    ) -> bool {
        match self.core.try_lock() {
            Ok(mut core) => core.pull_10ms_with_loopback(out, playing, loopback),
            Err(TryLockError::Poisoned(e)) => {
                e.into_inner()
                    .pull_10ms_with_loopback(out, playing, loopback)
            }
            Err(TryLockError::WouldBlock) => {
                self.contention_underruns.fetch_add(1, Ordering::Relaxed);
                out.fill(0.0);
                false
            }
        }
    }

    pub(crate) fn clear(&mut self) {
        let mut dummy = [0.0f32; OUTPUT_SIZE * 2];
        let _ = self.pull_10ms_with_loopback(&mut dummy, false, false);
    }
}

/// Shared call + watched-stream playout bus connecting network ingress to hardware pull playback.
pub(crate) struct CallPlayout {
    ingress: Arc<Mutex<PlayoutIngress>>,
    core: Arc<Mutex<PlayoutCore>>,
    roster: Mutex<RosterShadow>,
    mix_shadow: Mutex<HashMap<u64, (f32, bool)>>,
    garbage_rx: Mutex<rtrb::Consumer<Box<NetEq>>>,
    clips_rx: Mutex<rtrb::Consumer<Frame>>,
    user_clips_rx: Mutex<rtrb::Consumer<(u64, Frame)>>,
    speaking_mask: Arc<AtomicU64>,
    slot_occupied: Arc<AtomicU64>,
    slot_users: Arc<[AtomicU64; MAX_PARTICIPANTS]>,
    contention_underruns: Arc<AtomicU64>,
    stats_cache: Arc<Mutex<PlayoutStatsCache>>,
}

impl CallPlayout {
    pub(crate) fn new(sidechain: Arc<AtomicU32>) -> Self {
        let ingress = Arc::new(Mutex::new(PlayoutIngress::new()));
        let (garbage_tx, garbage_rx) = rtrb::RingBuffer::new(RETIRED_DECODER_CAP);
        let (clips_tap, clips_rx) = rtrb::RingBuffer::new(CLIPS_TAP_RING);
        let (user_clips_tap, user_clips_rx) = rtrb::RingBuffer::new(USER_CLIPS_TAP_RING);
        let speaking_mask = Arc::new(AtomicU64::new(0));
        let slot_occupied = Arc::new(AtomicU64::new(0));
        let slot_users = Arc::new(std::array::from_fn(|_| AtomicU64::new(0)));
        let stats_cache = Arc::new(Mutex::new(PlayoutStatsCache::default()));

        let mut voice_mixer = Mixer::stereo();
        voice_mixer.preallocate();
        let mut stream_mixer = Mixer::stereo();
        stream_mixer.preallocate();

        let core = Arc::new(Mutex::new(PlayoutCore {
            voice_mixer,
            stream_mixer,
            garbage_tx,
            scratch_packets: VecDeque::with_capacity(INGRESS_PACKET_CAP),
            scratch_controls: VecDeque::with_capacity(INGRESS_CONTROL_CAP),
            ingress: Arc::clone(&ingress),
            sidechain,
            speaking_mask: Arc::clone(&speaking_mask),
            slot_occupied: Arc::clone(&slot_occupied),
            slot_users: Arc::clone(&slot_users),
            render_tap: None,
            ref_frame: [0.0; 960],
            ref_half: 0,
            clips_tap,
            user_clips_tap,
            clips_frame: [0.0; 960],
            clips_half: 0,
            clips_half_active: false,
            loopback_rx: None,
            loopback_frame: [0.0; 1920],
            loopback_half: 0,
            loopback_primed: false,
            blocks_pulled: 0,
            underruns: 0,
            stream_underruns: 0,
            last_playing: true,
            stats_cache: Arc::clone(&stats_cache),
        }));

        Self {
            ingress,
            core,
            roster: Mutex::new(RosterShadow::default()),
            mix_shadow: Mutex::new(HashMap::new()),
            garbage_rx: Mutex::new(garbage_rx),
            clips_rx: Mutex::new(clips_rx),
            user_clips_rx: Mutex::new(user_clips_rx),
            speaking_mask,
            slot_occupied,
            slot_users,
            contention_underruns: Arc::new(AtomicU64::new(0)),
            stats_cache,
        }
    }

    fn reap_garbage(&self) -> usize {
        let mut reaped = 0;
        let mut rx = self.garbage_rx.lock().unwrap_or_else(|e| e.into_inner());
        while let Ok(dead) = rx.pop() {
            drop(dead);
            reaped += 1;
        }
        reaped
    }

    pub(crate) fn user_for_ssrc(&self, ssrc: u32) -> Option<u64> {
        self.roster
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .ssrc_to_user
            .get(&ssrc)
            .copied()
    }

    pub(crate) fn known_ssrc_count(&self) -> usize {
        self.roster
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .ssrc_to_user
            .len()
    }

    pub(crate) fn is_current_session(&self, generation: u64) -> bool {
        self.roster
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .session_gen
            == generation
    }

    pub(crate) fn announce_for(
        &self,
        generation: u64,
        user: u64,
        ssrc: u32,
    ) -> Result<bool, &'static str> {
        self.reap_garbage();
        // Hold `roster` across the `ingress` push (lock order: roster -> mix_shadow -> ingress)
        // so `begin_session` cannot interleave and leave `voice_mixer` out of sync with `roster`.
        let mut roster = self.roster.lock().unwrap_or_else(|e| e.into_inner());
        if roster.session_gen != generation {
            return Ok(false);
        }
        // SSRC 0 is never a real media stream (modules 31595, 510098 `createUser`, 695212 `UPDATE_SSRC`).
        if ssrc == 0 {
            return Ok(true);
        }
        if let Some(&owner) = roster.ssrc_to_user.get(&ssrc)
            && owner != user
        {
            return Err("Voice SSRC belongs to another participant");
        }
        if roster.user_to_ssrc.get(&user).copied() == Some(ssrc) {
            return Ok(true);
        }
        if !roster.user_to_ssrc.contains_key(&user)
            && roster.user_to_ssrc.len() >= MAX_PARTICIPANTS - 1
        {
            return Err("Voice decoder budget exceeded");
        }
        let decoder = PreparedDecoder(Mixer::new_speaker_decoder(true)?);
        if let Some(old_ssrc) = roster.user_to_ssrc.insert(user, ssrc) {
            roster.ssrc_to_user.remove(&old_ssrc);
        }
        roster.ssrc_to_user.insert(ssrc, user);

        let saved_mix = self
            .mix_shadow
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&user)
            .copied();
        let mut ing = self.ingress.lock().unwrap_or_else(|e| e.into_inner());
        ing.push_control(PlayoutControl::AnnounceVoice {
            user,
            ssrc,
            decoder,
        });
        if let Some((volume, muted)) = saved_mix {
            ing.push_control(PlayoutControl::SetUserMix {
                user,
                volume,
                muted,
            });
        }
        Ok(true)
    }

    #[cfg(test)]
    pub(crate) fn announce(&self, user: u64, ssrc: u32) -> Result<(), &'static str> {
        self.announce_for(0, user, ssrc).map(|_| ())
    }

    pub(crate) fn remove_for(&self, generation: u64, user: u64) -> bool {
        self.reap_garbage();
        let mut roster = self.roster.lock().unwrap_or_else(|e| e.into_inner());
        if roster.session_gen != generation {
            return false;
        }
        if let Some(ssrc) = roster.user_to_ssrc.remove(&user) {
            roster.ssrc_to_user.remove(&ssrc);
        }
        self.ingress
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_control(PlayoutControl::RemoveVoice { user });
        true
    }

    #[cfg(test)]
    pub(crate) fn remove(&self, user: u64) {
        let _ = self.remove_for(0, user);
    }

    pub(crate) fn clear_for(&self, generation: u64) -> bool {
        self.reap_garbage();
        let roster = self.roster.lock().unwrap_or_else(|e| e.into_inner());
        if roster.session_gen != generation {
            return false;
        }
        self.speaking_mask.store(0, Ordering::Release);
        self.ingress
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_control(PlayoutControl::ClearVoices);
        true
    }

    /// Clears voice playout for a Stage v0 -> v1 encryption switch, also dropping pre-switch
    /// voice packets still queued in `ingress.packets` before the audio callback drains them.
    /// Watched stream packets remain untouched.
    pub(crate) fn clear_for_switch(&self, generation: u64) -> bool {
        self.reap_garbage();
        let roster = self.roster.lock().unwrap_or_else(|e| e.into_inner());
        if roster.session_gen != generation {
            return false;
        }
        self.speaking_mask.store(0, Ordering::Release);
        let mut ing = self.ingress.lock().unwrap_or_else(|e| e.into_inner());
        ing.packets.retain(|p| p.stream_owner.is_some());
        ing.push_control(PlayoutControl::ClearVoices);
        true
    }

    fn reset_voices_locked(&self, roster: &mut RosterShadow) {
        roster.ssrc_to_user.clear();
        roster.user_to_ssrc.clear();
        self.speaking_mask.store(0, Ordering::Release);
        self.slot_occupied.store(0, Ordering::Release);
        let mut ing = self.ingress.lock().unwrap_or_else(|e| e.into_inner());
        ing.packets.retain(|p| p.stream_owner.is_some());
        ing.controls.retain(|c| {
            !matches!(
                c,
                PlayoutControl::AnnounceVoice { .. }
                    | PlayoutControl::RemoveVoice { .. }
                    | PlayoutControl::ClearVoices
                    | PlayoutControl::ResetVoices
                    | PlayoutControl::SetUserClips { .. }
            )
        });
        ing.push_control(PlayoutControl::ResetVoices);
    }

    /// Starts a new voice session on this playout: clears the voice SSRC roster, speaking slots,
    /// and queued voice decoders while keeping per-user mix (volume/mute) and watched streams.
    /// Returns a generation token so an earlier session's drop cannot clear this session's state.
    pub(crate) fn begin_session(&self) -> u64 {
        self.reap_garbage();
        let mut roster = self.roster.lock().unwrap_or_else(|e| e.into_inner());
        roster.session_gen = roster.session_gen.wrapping_add(1).max(1);
        let generation = roster.session_gen;
        self.reset_voices_locked(&mut roster);
        generation
    }

    /// Ends the voice session identified by `generation`. Returns `false` without touching playout
    /// when a newer session has already begun.
    pub(crate) fn end_session(&self, generation: u64) -> bool {
        self.reap_garbage();
        let mut roster = self.roster.lock().unwrap_or_else(|e| e.into_inner());
        if roster.session_gen != generation {
            return false;
        }
        self.reset_voices_locked(&mut roster);
        true
    }

    pub(crate) fn set_user_mix(&self, user: u64, volume: f32, muted: bool) {
        {
            let mut shadow = self.mix_shadow.lock().unwrap_or_else(|e| e.into_inner());
            if volume == 1.0 && !muted {
                shadow.remove(&user);
            } else {
                shadow.insert(user, (volume, muted));
            }
        }
        self.ingress
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_control(PlayoutControl::SetUserMix {
                user,
                volume,
                muted,
            });
    }

    pub(crate) fn sync_user_mix_table(&self, table: &HashMap<u64, (f32, bool)>) {
        {
            let mut shadow = self.mix_shadow.lock().unwrap_or_else(|e| e.into_inner());
            shadow.clear();
            shadow.extend(table.iter().map(|(&u, &m)| (u, m)));
        }
        let mut ing = self.ingress.lock().unwrap_or_else(|e| e.into_inner());
        for (&user, &(volume, muted)) in table {
            ing.push_control(PlayoutControl::SetUserMix {
                user,
                volume,
                muted,
            });
        }
    }

    pub(crate) fn set_user_clips_for(&self, generation: u64, user: u64, allow: bool) -> bool {
        let roster = self.roster.lock().unwrap_or_else(|e| e.into_inner());
        if roster.session_gen != generation {
            return false;
        }
        self.ingress
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_control(PlayoutControl::SetUserClips { user, allow });
        true
    }

    #[cfg(test)]
    pub(crate) fn set_user_clips(&self, user: u64, allow: bool) {
        let _ = self.set_user_clips_for(0, user, allow);
    }

    #[cfg(test)]
    pub(crate) fn pop_clips_20ms(&self) -> Option<Frame> {
        self.clips_rx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pop()
            .ok()
    }

    pub(crate) fn pop_user_clips_20ms(&self) -> Option<(u64, Frame)> {
        self.user_clips_rx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pop()
            .ok()
    }

    pub(crate) fn clear_clips_tap(&self) {
        let mut rx = self.clips_rx.lock().unwrap_or_else(|e| e.into_inner());
        while rx.pop().is_ok() {}
        let mut urx = self.user_clips_rx.lock().unwrap_or_else(|e| e.into_inner());
        while urx.pop().is_ok() {}
    }

    pub(crate) fn push_packet_for(
        &self,
        generation: u64,
        ssrc: u32,
        sequence: u16,
        timestamp: u32,
        opus: &[u8],
    ) -> bool {
        let roster = self.roster.lock().unwrap_or_else(|e| e.into_inner());
        if roster.session_gen != generation {
            return false;
        }
        self.ingress
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_packet(None, ssrc, sequence, timestamp, opus);
        true
    }

    #[cfg(test)]
    pub(crate) fn push_packet(&self, ssrc: u32, sequence: u16, timestamp: u32, opus: &[u8]) {
        let _ = self.push_packet_for(0, ssrc, sequence, timestamp, opus);
    }

    fn reset_stream_locked(&self, owner: u64) {
        let mut ing = self.ingress.lock().unwrap_or_else(|e| e.into_inner());
        ing.packets.retain(|p| p.stream_owner != Some(owner));
        ing.controls.retain(|c| {
            !matches!(
                c,
                PlayoutControl::AnnounceStream { owner: o, .. }
                    | PlayoutControl::RemoveStream { owner: o }
                    | PlayoutControl::ClearStream { owner: o }
                    if *o == owner
            )
        });
        ing.push_control(PlayoutControl::RemoveStream { owner });
    }

    /// Starts a new watched stream session for `owner`, resetting any queued stream controls and
    /// packets for `owner` while returning a generation token that refuses older connections.
    pub(crate) fn begin_stream_session(&self, owner: u64) -> u64 {
        self.reap_garbage();
        let mut roster = self.roster.lock().unwrap_or_else(|e| e.into_inner());
        roster.next_stream_gen = roster.next_stream_gen.wrapping_add(1).max(1);
        let generation = roster.next_stream_gen;
        roster.stream_gens.insert(owner, generation);
        self.reset_stream_locked(owner);
        generation
    }

    /// Ends the watched stream session for `owner` if `generation` is still current.
    pub(crate) fn end_stream_session(&self, owner: u64, generation: u64) -> bool {
        self.reap_garbage();
        let mut roster = self.roster.lock().unwrap_or_else(|e| e.into_inner());
        if roster.stream_gens.get(&owner).copied() != Some(generation) {
            return false;
        }
        roster.stream_gens.remove(&owner);
        self.reset_stream_locked(owner);
        true
    }

    pub(crate) fn announce_stream_for(
        &self,
        generation: u64,
        owner: u64,
        ssrc: u32,
        volume: f32,
    ) -> bool {
        self.reap_garbage();
        let roster = self.roster.lock().unwrap_or_else(|e| e.into_inner());
        if roster.stream_gens.get(&owner).copied().unwrap_or(0) != generation {
            return false;
        }
        if ssrc == 0 {
            return true;
        }
        let Ok(neteq) = Mixer::new_speaker_decoder(true) else {
            return false;
        };
        let decoder = PreparedDecoder(neteq);
        self.ingress
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_control(PlayoutControl::AnnounceStream {
                owner,
                ssrc,
                volume,
                decoder,
            });
        true
    }

    #[cfg(test)]
    pub(crate) fn announce_stream(&self, owner: u64, ssrc: u32, volume: f32) {
        let _ = self.announce_stream_for(0, owner, ssrc, volume);
    }

    pub(crate) fn remove_stream_for(&self, generation: u64, owner: u64) -> bool {
        self.reap_garbage();
        let roster = self.roster.lock().unwrap_or_else(|e| e.into_inner());
        if roster.stream_gens.get(&owner).copied().unwrap_or(0) != generation {
            return false;
        }
        self.ingress
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_control(PlayoutControl::RemoveStream { owner });
        true
    }

    pub(crate) fn clear_stream_for(&self, generation: u64, owner: u64) -> bool {
        let roster = self.roster.lock().unwrap_or_else(|e| e.into_inner());
        if roster.stream_gens.get(&owner).copied().unwrap_or(0) != generation {
            return false;
        }
        self.ingress
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_control(PlayoutControl::ClearStream { owner });
        true
    }

    /// Clears watched stream `owner` for a Stage v0 -> v1 encryption switch, also dropping
    /// pre-switch packets for `owner` still queued in `ingress.packets` before the audio callback
    /// drains them. Voice packets and other streams remain untouched.
    pub(crate) fn clear_stream_for_switch(&self, generation: u64, owner: u64) -> bool {
        let roster = self.roster.lock().unwrap_or_else(|e| e.into_inner());
        if roster.stream_gens.get(&owner).copied().unwrap_or(0) != generation {
            return false;
        }
        let mut ing = self.ingress.lock().unwrap_or_else(|e| e.into_inner());
        ing.packets.retain(|p| p.stream_owner != Some(owner));
        ing.push_control(PlayoutControl::ClearStream { owner });
        true
    }

    pub(crate) fn clear_all_streams_for(&self, generation: u64) -> bool {
        self.reap_garbage();
        let roster = self.roster.lock().unwrap_or_else(|e| e.into_inner());
        if roster.session_gen != generation {
            return false;
        }
        self.ingress
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_control(PlayoutControl::ClearAllStreams);
        true
    }

    pub(crate) fn set_stream_volume(&self, owner: u64, volume: f32) {
        self.ingress
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_control(PlayoutControl::SetStreamVolume { owner, volume });
    }

    pub(crate) fn push_stream_packet_for(
        &self,
        generation: u64,
        owner: u64,
        ssrc: u32,
        sequence: u16,
        timestamp: u32,
        opus: &[u8],
    ) -> bool {
        let roster = self.roster.lock().unwrap_or_else(|e| e.into_inner());
        if roster.stream_gens.get(&owner).copied().unwrap_or(0) != generation {
            return false;
        }
        self.ingress
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_packet(Some(owner), ssrc, sequence, timestamp, opus);
        true
    }

    #[cfg(test)]
    pub(crate) fn push_stream_packet(
        &self,
        owner: u64,
        ssrc: u32,
        sequence: u16,
        timestamp: u32,
        opus: &[u8],
    ) {
        let _ = self.push_stream_packet_for(0, owner, ssrc, sequence, timestamp, opus);
    }

    /// Populates `out` with currently speaking user IDs read lock-free from the `AtomicU64` slot bitmask.
    pub(crate) fn speaking_users(&self, out: &mut Vec<u64>) {
        out.clear();
        let occupied = self.slot_occupied.load(Ordering::Acquire);
        let mut active = self.speaking_mask.load(Ordering::Acquire) & occupied;
        while active != 0 {
            let slot = active.trailing_zeros() as usize;
            active &= active - 1;
            if slot < MAX_PARTICIPANTS {
                out.push(self.slot_users[slot].load(Ordering::Acquire));
            }
        }
    }

    /// Creates a pull reader for `Playback` and its paired 20 ms mono AEC3/recorder render tap consumer.
    pub(crate) fn open_reader(&self) -> (PlayoutReader, rtrb::Consumer<Frame>) {
        let (tap_prod, tap_cons) = rtrb::RingBuffer::new(RENDER_TAP_RING);
        {
            let mut core = self.core.lock().unwrap_or_else(|e| e.into_inner());
            core.render_tap = Some(tap_prod);
            core.ref_half = 0;
        }
        (
            PlayoutReader {
                core: Arc::clone(&self.core),
                contention_underruns: Arc::clone(&self.contention_underruns),
            },
            tap_cons,
        )
    }

    /// Creates a lock-free loopback producer played directly inside `PlayoutReader` without feeding AEC3 `render_tap`.
    pub(crate) fn open_loopback(&self) -> rtrb::Producer<Stereo> {
        let (prod, cons) = rtrb::RingBuffer::new(16);
        let mut core = self.core.lock().unwrap_or_else(|e| e.into_inner());
        core.loopback_rx = Some(cons);
        core.loopback_half = 0;
        core.loopback_primed = false;
        prod
    }

    /// Pulls one 20 ms stereo frame (two 10 ms blocks) for headless/simulated operation; returns `None` when silent.
    pub(crate) fn pull_20ms(&self, playing: bool) -> Option<Stereo> {
        let mut out = [0.0f32; 1920];
        let mut core = self.core.lock().unwrap_or_else(|e| e.into_inner());
        let (first, second) = out.split_at_mut(OUTPUT_SIZE * 2);
        let a = core.pull_10ms_with_loopback(first.try_into().expect("first 10 ms half"), playing, false);
        let b = core.pull_10ms_with_loopback(second.try_into().expect("second 10 ms half"), playing, false);
        (a || b).then_some(out)
    }

    /// Returns the latest telemetry snapshot without blocking the playback callback.
    pub(crate) fn stats_snapshot(&self) -> PlayoutStatsCache {
        self.reap_garbage();
        let mut snapshot = self
            .stats_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        snapshot.underruns += self.contention_underruns.load(Ordering::Relaxed);
        snapshot
    }

    /// The receive streams since the last call of this: counters over the whole interval, delays as they are now.
    pub(crate) fn take_voice_report(&self) -> Report {
        let mut cache = self.stats_cache.lock().unwrap_or_else(|e| e.into_inner());
        let report = cache.voice_report;
        cache.voice_report.since = Default::default();
        cache.voice_report.mix = Default::default();
        report
    }

    #[cfg(test)]
    pub(crate) fn publish_stats_now(&self) -> PlayoutStatsCache {
        let mut core = self.core.lock().unwrap_or_else(|e| e.into_inner());
        let dropped = core.drain_ingress_nonblocking();
        core.publish_stats(dropped);
        drop(core);
        self.stats_snapshot()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opus2::{Application, Channels, Encoder};

    fn opus_sine(freq_rad_per_sample: f32, count: usize) -> Vec<Vec<u8>> {
        let mut encoder = Encoder::new(48_000, Channels::Mono, Application::Voip).unwrap();
        (0..count)
            .map(|k| {
                let pcm: Frame = std::array::from_fn(|i| {
                    ((k * 960 + i) as f32 * freq_rad_per_sample).sin() * 0.25
                });
                let mut out = [0u8; 1275];
                let n = encoder.encode_float(&pcm, &mut out).unwrap();
                out[..n].to_vec()
            })
            .collect()
    }

    /// The call's five-second log line counts every packet of its interval, though the playout publishes its
    /// statistics every 200 ms; it showed only the last 200 ms (about ten packets) before.
    #[test]
    fn the_receive_report_counts_the_whole_interval() {
        let playout = CallPlayout::new(Arc::new(AtomicU32::new(0)));
        playout.announce(1, 11).unwrap();
        let packets = opus_sine(0.05, 100);
        for (n, packet) in packets.iter().enumerate() {
            playout.push_packet(11, n as u16, (n * 960) as u32, packet);
            let _ = playout.pull_20ms(true);
        }
        for _ in 0..20 {
            let _ = playout.pull_20ms(true);
        }
        let report = playout.take_voice_report();
        assert_eq!(report.since.packets_received, 100);
        assert!(report.mix.samples > 0);
        let level = report.mix.db();
        // A sine at 0.25 is -15 dBFS RMS; the first packets wait in the buffer.
        assert!((-19.0..-13.0).contains(&level), "mix level {level}");
        let again = playout.take_voice_report();
        assert_eq!(again.since.packets_received, 0);
        assert_eq!(again.mix.samples, 0);
    }

    fn opus_stereo_sine(count: usize) -> Vec<Vec<u8>> {
        let mut encoder = Encoder::new(48_000, Channels::Stereo, Application::Audio).unwrap();
        (0..count)
            .map(|k| {
                let mut pcm = [0.0f32; 1920];
                for i in 0..960 {
                    let s = ((k * 960 + i) as f32 * 0.05).sin() * 0.3;
                    pcm[i * 2] = s;
                    pcm[i * 2 + 1] = -s;
                }
                let mut out = [0u8; 1275];
                let n = encoder.encode_float(&pcm, &mut out).unwrap();
                out[..n].to_vec()
            })
            .collect()
    }

    /// A sender at Opus's top rate (patched clients send 512 kb/s stereo) fills a 20 ms packet with 1276 bytes: the
    /// longest frame, 1275, and the byte that names its kind.
    #[test]
    fn a_speaker_at_the_top_opus_rate_is_heard() {
        let mut encoder = Encoder::new(48_000, Channels::Stereo, Application::Audio).unwrap();
        encoder.set_bitrate(opus2::Bitrate::Max).unwrap();
        encoder.set_vbr(false).unwrap();
        let playout = CallPlayout::new(Arc::new(AtomicU32::new(0)));
        playout.announce(1, 11).unwrap();
        for k in 0..50usize {
            let pcm: Stereo = std::array::from_fn(|i| {
                ((k * 960 + i / 2) as f32 * 0.05).sin() * 0.3
            });
            let mut out = [0u8; 1500];
            let n = encoder.encode_float(&pcm, &mut out).unwrap();
            assert_eq!(n, 1276);
            playout.push_packet(11, k as u16, (k * 960) as u32, &out[..n]);
            let _ = playout.pull_20ms(true);
        }
        let report = playout.take_voice_report();
        assert_eq!(report.since.packets_received, 50);
        let level = report.mix.db();
        assert!((-18.0..-10.0).contains(&level), "mix level {level}");
    }

    /// 20 ms packets of a tone of `left` and one of `right` radians per sample, coded in stereo.
    fn opus_two_tones(left: f32, right: f32, count: usize) -> Vec<Vec<u8>> {
        let mut encoder = Encoder::new(48_000, Channels::Stereo, Application::Audio).unwrap();
        encoder.set_bitrate(opus2::Bitrate::Bits(128_000)).unwrap();
        (0..count)
            .map(|k| {
                let pcm: Stereo = std::array::from_fn(|i| {
                    let step = if i % 2 == 0 { left } else { right };
                    ((k * 960 + i / 2) as f32 * step).sin() * 0.25
                });
                let mut out = [0u8; 1275];
                let n = encoder.encode_float(&pcm, &mut out).unwrap();
                out[..n].to_vec()
            })
            .collect()
    }

    /// What user 1 plays of `packets`, left and right, once the first 100 ms are over.
    fn played(packets: &[Vec<u8>]) -> (Vec<f32>, Vec<f32>) {
        let playout = CallPlayout::new(Arc::new(AtomicU32::new(0)));
        playout.announce(1, 11).unwrap();
        let (mut left, mut right) = (Vec::new(), Vec::new());
        for (n, packet) in packets.iter().enumerate() {
            playout.push_packet(11, n as u16, (n * 960) as u32, packet);
            let frame = playout.pull_20ms(true).expect("one frame per packet");
            if n >= 5 {
                for pair in frame.as_chunks::<2>().0 {
                    left.push(pair[0]);
                    right.push(pair[1]);
                }
            }
        }
        (left, right)
    }

    /// The amplitude of the tone of `step` radians per sample in `signal`, the mean of its 20 ms pieces: the playout
    /// buffer may stretch the tone in between.
    fn tone(signal: &[f32], step: f32) -> f32 {
        let pieces = signal.as_chunks::<960>().0;
        let amplitude = |piece: &[f32; 960]| {
            let (mut cos, mut sin) = (0.0f64, 0.0f64);
            for (n, sample) in piece.iter().enumerate() {
                let phase = n as f64 * f64::from(step);
                cos += f64::from(*sample) * phase.cos();
                sin += f64::from(*sample) * phase.sin();
            }
            2.0 * cos.hypot(sin) / 960.0
        };
        (pieces.iter().map(amplitude).sum::<f64>() / pieces.len() as f64) as f32
    }

    /// A music bot sends stereo as an ordinary voice: what it has on the left stays on the left.
    #[test]
    fn a_stereo_voice_keeps_its_two_channels() {
        let (low, high) = (0.05, 0.13);
        let (left, right) = played(&opus_two_tones(low, high, 60));
        assert!(
            (tone(&left, low) - 0.25).abs() < 0.03,
            "{}",
            tone(&left, low)
        );
        assert!(
            (tone(&right, high) - 0.25).abs() < 0.03,
            "{}",
            tone(&right, high)
        );
        assert!(
            tone(&left, high) < 0.02,
            "right leaks left: {}",
            tone(&left, high)
        );
        assert!(
            tone(&right, low) < 0.02,
            "left leaks right: {}",
            tone(&right, low)
        );
    }

    /// A microphone, sent as one channel or as the same samples on both, plays the same in both ears.
    #[test]
    fn a_mono_voice_is_identical_in_both_ears() {
        for (name, packets) in [
            ("one channel", opus_sine(0.05, 60)),
            ("the same on both", opus_two_tones(0.05, 0.05, 60)),
        ] {
            let (left, right) = played(&packets);
            assert_eq!(left, right, "{name}");
            assert!(
                (tone(&left, 0.05) - 0.25).abs() < 0.03,
                "{name}: {}",
                tone(&left, 0.05)
            );
        }
    }

    #[test]
    fn device_pull_decodes_publishes_speaking_and_feeds_render_tap() {
        let sidechain = Arc::new(AtomicU32::new(0));
        let playout = CallPlayout::new(sidechain);
        let (mut reader, mut tap) = playout.open_reader();

        playout.announce(42, 1001).unwrap();
        let packets = opus_sine(0.04, 6);
        for (i, p) in packets.iter().enumerate() {
            playout.push_packet(1001, i as u16, i as u32 * 960, p);
        }

        let mut half = [0.0f32; 960];
        let mut non_silent_pulls = 0usize;
        for _ in 0..6 {
            if reader.pull_10ms(&mut half, true) {
                non_silent_pulls += 1;
            }
        }
        assert!(non_silent_pulls >= 2);

        // Two 10 ms pulls produce one 960-sample mono reference frame on render_tap.
        let mut rendered = 0usize;
        while let Ok(mono) = tap.pop() {
            assert!(mono.iter().any(|s| s.abs() > 0.01));
            rendered += 1;
        }
        assert!(rendered >= 1);

        let mut speakers = Vec::new();
        playout.speaking_users(&mut speakers);
        assert_eq!(speakers, vec![42]);

        // Clearing or removing stops speaking immediately.
        playout.remove(42);
        let _ = reader.pull_10ms(&mut half, true);
        playout.speaking_users(&mut speakers);
        assert!(speakers.is_empty());
    }

    #[test]
    fn deafen_flushes_mixers_and_silences_output() {
        let sidechain = Arc::new(AtomicU32::new(0));
        let playout = CallPlayout::new(sidechain);
        let (mut reader, mut tap) = playout.open_reader();

        playout.announce(7, 77).unwrap();
        let packets = opus_sine(0.03, 5);
        for (i, p) in packets.iter().enumerate() {
            playout.push_packet(77, i as u16, i as u32 * 960, p);
        }
        let mut half = [0.0f32; 960];
        assert!(reader.pull_10ms(&mut half, true));
        assert!(half.iter().any(|s| s.abs() > 0.01));

        // Drain any tap frames from active period.
        while tap.pop().is_ok() {}

        // Pulling with playing=false silences output, flushes NetEq, and emits a continuous silent reference frame.
        assert!(!reader.pull_10ms(&mut half, false));
        assert!(half.iter().all(|&s| s == 0.0));
        let trailing = tap.pop().expect("continuous 20 ms render reference on deafen");
        assert!(!reader.pull_10ms(&mut half, false));
        assert!(!reader.pull_10ms(&mut half, false));
        let silent = tap.pop().expect("continuous silence frame while deafened");
        assert!(silent.iter().all(|&s| s == 0.0));
        let _ = trailing;

        let mut speakers = Vec::new();
        playout.speaking_users(&mut speakers);
        assert!(speakers.is_empty());

        // Re-enabling without new packets stays silent because flush occurred.
        assert!(!reader.pull_10ms(&mut half, true));
        assert!(half.iter().all(|&s| s == 0.0));
    }

    #[test]
    fn watched_stream_audio_joins_in_stereo_and_ducks_on_voice() {
        let sidechain = Arc::new(AtomicU32::new(50));
        let playout = CallPlayout::new(sidechain);
        let (mut reader, _) = playout.open_reader();

        playout.announce_stream(99, 555, 1.0);
        let stream_pkts = opus_stereo_sine(6);
        for (i, p) in stream_pkts.iter().enumerate() {
            playout.push_stream_packet(99, 555, i as u16, i as u32 * 960, p);
        }
        let mut half = [0.0f32; 960];
        // Skip Opus's 6.5 ms initial encoder lookahead before measuring steady-state RMS.
        assert!(reader.pull_10ms(&mut half, true));
        assert!(reader.pull_10ms(&mut half, true));
        assert!(reader.pull_10ms(&mut half, true));
        let stream_only_rms = (half.iter().map(|s| s * s).sum::<f32>() / 960.0).sqrt();
        assert!(stream_only_rms > 0.05);

        // Add an audible speaker at unity gain so sidechain attenuation reduces stream contribution cleanly.
        playout.announce(10, 111).unwrap();
        let voice_pkts = opus_sine(0.04, 6);
        for (i, p) in voice_pkts.iter().enumerate() {
            playout.push_packet(111, i as u16, i as u32 * 960, p);
        }
        let mut mixed_half = [0.0f32; 960];
        // Skip voice encoder's initial lookahead ramp so voice exceeds the sidechain threshold.
        assert!(reader.pull_10ms(&mut mixed_half, true));
        assert!(reader.pull_10ms(&mut mixed_half, true));
        assert!(reader.pull_10ms(&mut mixed_half, true));
        // L and R contain symmetric voice + antisymmetric stereo stream: `(L - R) * 0.5` isolates the ducked stream!
        let ducked_stream_rms = (mixed_half
            .as_chunks::<2>()
            .0
            .iter()
            .map(|lr| {
                let s = (lr[0] - lr[1]) * 0.5;
                s * s
            })
            .sum::<f32>()
            / 480.0)
            .sqrt();
        assert!(
            ducked_stream_rms < stream_only_rms * 0.75,
            "expected sidechain duck: ducked={ducked_stream_rms} vs stream_only={stream_only_rms}"
        );
        let _ = playout.publish_stats_now();
    }

    #[test]
    fn rt_pull_queues_retired_decoders_without_dropping_on_audio_thread() {
        let sidechain = Arc::new(AtomicU32::new(0));
        let playout = CallPlayout::new(sidechain);
        let (mut reader, _) = playout.open_reader();

        playout.announce(42, 1001).unwrap();
        let mut half = [0.0f32; 960];
        let _ = reader.pull_10ms(&mut half, true);

        // Replace SSRC for the same user, update mix, and push a >32-packet burst on ingress.
        playout.announce(42, 1002).unwrap();
        playout.set_user_mix(42, 0.75, false);
        let burst = opus_sine(0.05, 40);
        for (i, p) in burst.iter().enumerate() {
            playout.push_packet(1002, i as u16, i as u32 * 960, p);
        }
        assert!(reader.pull_10ms(&mut half, true));
        assert_eq!(playout.reap_garbage(), 1);

        // Removing the speaker during RT pull retires its decoder onto the non-RT reaper ring.
        playout.remove(42);
        let _ = reader.pull_10ms(&mut half, true);
        assert_eq!(playout.reap_garbage(), 1);
    }

    #[test]
    fn open_loopback_plays_audio_without_polluting_render_tap() {
        let sidechain = Arc::new(AtomicU32::new(0));
        let playout = CallPlayout::new(sidechain);
        let (mut reader, mut tap) = playout.open_reader();
        let mut loopback_tx = playout.open_loopback();

        loopback_tx.push([0.4f32; 1920]).unwrap();
        loopback_tx.push([0.4f32; 1920]).unwrap();

        let mut half = [0.0f32; 960];
        let _ = reader.pull_10ms_with_loopback(&mut half, false, true);
        assert!(half.iter().all(|&s| (s - 0.4).abs() < 1e-6));
        let _ = reader.pull_10ms_with_loopback(&mut half, false, true);
        assert!(half.iter().all(|&s| (s - 0.4).abs() < 1e-6));

        let reference = tap.pop().expect("continuous render_tap frame");
        assert!(
            reference.iter().all(|&s| s == 0.0),
            "Mic Test loopback audio must never enter AEC3 render_tap"
        );
    }

    #[test]
    fn clips_tap_collects_only_consented_speakers_when_clips_enabled() {
        let was_enabled = dc_clips::recorder().is_enabled();
        dc_clips::recorder().configure(true, 30_000);

        let sidechain = Arc::new(AtomicU32::new(0));
        let playout = CallPlayout::new(sidechain);
        let (mut reader, _) = playout.open_reader();
        playout.announce(1, 101).unwrap();
        playout.announce(2, 202).unwrap();

        let pkts_a = opus_sine(0.04, 6);
        let pkts_b = opus_sine(0.08, 6);
        for (i, (pa, pb)) in pkts_a.iter().zip(pkts_b.iter()).enumerate() {
            playout.push_packet(101, i as u16, i as u32 * 960, pa);
            playout.push_packet(202, i as u16, i as u32 * 960, pb);
        }

        let mut half = [0.0f32; 960];
        for _ in 0..4 {
            let _ = reader.pull_10ms(&mut half, true);
        }
        assert!(playout.pop_clips_20ms().is_none());

        playout.set_user_clips(1, true);
        for _ in 0..6 {
            let _ = reader.pull_10ms(&mut half, true);
        }
        let mut captured = None;
        while let Some(frame) = playout.pop_clips_20ms() {
            captured = Some(frame);
        }
        let frame = captured.expect("consented speaker produces 20 ms clip frame");
        assert!(frame.iter().any(|&s| s.abs() > 0.001));

        dc_clips::recorder().configure(was_enabled, 30_000);
        playout.clear_clips_tap();
        assert!(playout.pop_clips_20ms().is_none());
    }

    #[test]
    fn set_user_mix_preserves_zero_volume_past_legacy_128_control_cap() {
        let sidechain = Arc::new(AtomicU32::new(0));
        let playout = CallPlayout::new(sidechain);
        let (mut reader, _) = playout.open_reader();

        // Push 320 user mixes before audio pull (simulating an account with >128 saved localVolumes).
        // User 1 is pushed first at 0.0 volume so a small ring buffer would evict it first.
        playout.set_user_mix(1, 0.0, false);
        for user in 2..=320u64 {
            playout.set_user_mix(user, 0.5, false);
        }
        playout.announce(1, 1001).unwrap();

        let pkts = opus_sine(0.05, 8);
        for (i, p) in pkts.iter().enumerate() {
            playout.push_packet(1001, i as u16, i as u32 * 960, p);
        }
        let mut half = [0.0f32; 960];
        for _ in 0..8 {
            let _ = reader.pull_10ms(&mut half, true);
            assert!(
                half.iter().all(|&s| s == 0.0),
                "0% user volume must remain silent even after 320 queued mix controls"
            );
        }
    }

    #[test]
    fn announcing_zero_ssrc_keeps_known_ssrc_and_never_collides() {
        let playout = CallPlayout::new(Arc::new(AtomicU32::new(0)));
        playout.announce(1, 1001).unwrap();
        // Op 5 with ssrc == 0 must not overwrite the known SSRC or claim 0 for user 1.
        playout.announce(1, 0).unwrap();
        assert_eq!(playout.user_for_ssrc(1001), Some(1));
        assert_eq!(playout.user_for_ssrc(0), None);
        // A second user announcing ssrc == 0 must not collide with user 1.
        playout.announce(2, 0).unwrap();
        assert_eq!(playout.user_for_ssrc(1001), Some(1));
        assert_eq!(playout.user_for_ssrc(0), None);
    }

    #[test]
    fn stale_session_roster_changes_are_refused_for_calls_and_streams() {
        let playout = CallPlayout::new(Arc::new(AtomicU32::new(0)));
        let (mut reader, _) = playout.open_reader();
        let pkts = opus_sine(0.05, 6);
        let rms = |buf: &[f32]| (buf.iter().map(|s| s * s).sum::<f32>() / buf.len() as f32).sqrt();
        let mut half = [0.0f32; 960];

        // Voice sessions: gen 2 replaces gen 1.
        let gen1 = playout.begin_session();
        assert_eq!(playout.announce_for(gen1, 10, 1001), Ok(true));
        let gen2 = playout.begin_session();
        assert_eq!(playout.announce_for(gen2, 20, 1001), Ok(true));

        // Every roster mutation from older gen 1 must be refused without touching gen 2.
        assert_eq!(playout.announce_for(gen1, 10, 1001), Ok(false));
        assert_eq!(playout.announce_for(gen1, 10, 2002), Ok(false));
        assert!(!playout.remove_for(gen1, 20));
        assert!(!playout.clear_for(gen1));
        assert!(!playout.set_user_clips_for(gen1, 20, true));
        assert!(!playout.clear_all_streams_for(gen1));
        assert!(!playout.push_packet_for(gen1, 1001, 0, 0, &pkts[0]));
        assert!(!playout.end_session(gen1));

        assert_eq!(playout.user_for_ssrc(1001), Some(20));
        assert_eq!(playout.user_for_ssrc(2002), None);
        for (i, p) in pkts.iter().enumerate() {
            assert!(playout.push_packet_for(gen2, 1001, i as u16, i as u32 * 960, p));
        }
        let mut voice_rms = 0.0f32;
        for _ in 0..8 {
            if reader.pull_10ms(&mut half, true) {
                voice_rms = voice_rms.max(rms(&half));
            }
        }
        assert!(voice_rms > 0.05, "gen2 voice audio must play (rms={voice_rms})");

        // Stream sessions: sgen 2 replaces sgen 1 for owner 99.
        let sgen1 = playout.begin_stream_session(99);
        assert!(playout.announce_stream_for(sgen1, 99, 9901, 1.0));
        let sgen2 = playout.begin_stream_session(99);
        assert!(playout.announce_stream_for(sgen2, 99, 9902, 1.0));

        // Older stream generation must be refused on announce, remove, clear, push, and end.
        assert!(!playout.announce_stream_for(sgen1, 99, 9901, 1.0));
        assert!(!playout.remove_stream_for(sgen1, 99));
        assert!(!playout.clear_stream_for(sgen1, 99));
        assert!(!playout.push_stream_packet_for(sgen1, 99, 9901, 0, 0, &pkts[0]));
        assert!(!playout.end_stream_session(99, sgen1));

        // Flush voice so only stream 99 audio is measured.
        assert!(playout.clear_for(gen2));
        for (i, p) in pkts.iter().enumerate() {
            assert!(playout.push_stream_packet_for(sgen2, 99, 9902, i as u16, i as u32 * 960, p));
        }
        let mut stream_rms = 0.0f32;
        for _ in 0..20 {
            if reader.pull_10ms(&mut half, true) {
                stream_rms = stream_rms.max(rms(&half));
            }
        }
        assert!(stream_rms > 0.05, "sgen2 stream audio must play (rms={stream_rms})");
        assert_eq!(playout.stats_snapshot().stream_speakers.len(), 1);

        // Ending the current stream session removes it cleanly.
        assert!(playout.end_stream_session(99, sgen2));
        for _ in 0..20 {
            let _ = reader.pull_10ms(&mut half, true);
        }
        assert_eq!(playout.stats_snapshot().stream_speakers.len(), 0);
    }

    #[test]
    fn clear_for_switch_drops_queued_ingress_packets_while_clear_for_keeps_existing_behavior() {
        let playout = CallPlayout::new(Arc::new(AtomicU32::new(0)));
        let (mut reader, _) = playout.open_reader();
        let pkts = opus_sine(0.05, 6);
        let rms = |buf: &[f32]| (buf.iter().map(|s| s * s).sum::<f32>() / buf.len() as f32).sqrt();
        let mut half = [0.0f32; 960];

        let vgen = playout.begin_session();
        assert_eq!(playout.announce_for(vgen, 10, 1001), Ok(true));
        let sgen = playout.begin_stream_session(99);
        assert!(playout.announce_stream_for(sgen, 99, 9901, 1.0));
        // Drain announce controls into the mixers before queueing test packets.
        let _ = reader.pull_10ms(&mut half, true);

        // 1. Existing clear_for keeps packets queued in ingress.packets before the callback runs.
        for (i, p) in pkts.iter().enumerate() {
            assert!(playout.push_packet_for(vgen, 1001, i as u16, i as u32 * 960, p));
        }
        assert!(playout.clear_for(vgen));
        let mut ordinary_rms = 0.0f32;
        for _ in 0..10 {
            if reader.pull_10ms(&mut half, true) {
                ordinary_rms = ordinary_rms.max(rms(&half));
            }
        }
        assert!(
            ordinary_rms > 0.05,
            "ordinary clear_for must keep existing behavior (rms={ordinary_rms})"
        );
        // Drain mixer back to silence.
        assert!(playout.clear_for_switch(vgen));
        for _ in 0..4 {
            let _ = reader.pull_10ms(&mut half, true);
        }

        // 2. clear_for_switch drops queued voice packets without dropping watched stream packets.
        for (i, p) in pkts.iter().enumerate() {
            assert!(playout.push_packet_for(vgen, 1001, (i + 20) as u16, (i as u32 + 20) * 960, p));
            assert!(playout.push_stream_packet_for(
                sgen,
                99,
                9901,
                i as u16,
                i as u32 * 960,
                p
            ));
        }
        assert!(playout.clear_for_switch(vgen));
        // Remove the stream so we can verify voice alone was dropped first, after checking stream survived.
        let mut stream_survived_rms = 0.0f32;
        for _ in 0..12 {
            if reader.pull_10ms(&mut half, true) {
                stream_survived_rms = stream_survived_rms.max(rms(&half));
            }
        }
        assert!(
            stream_survived_rms > 0.05,
            "clear_for_switch must preserve watched stream audio (rms={stream_survived_rms})"
        );
        assert!(playout.clear_stream_for_switch(sgen, 99));
        for _ in 0..4 {
            let _ = reader.pull_10ms(&mut half, true);
        }

        // Voice packets queued right before clear_for_switch produce pure silence.
        for (i, p) in pkts.iter().enumerate() {
            assert!(playout.push_packet_for(vgen, 1001, (i + 40) as u16, (i as u32 + 40) * 960, p));
        }
        assert!(playout.clear_for_switch(vgen));
        let mut voice_after_switch_rms = 0.0f32;
        for _ in 0..12 {
            if reader.pull_10ms(&mut half, true) {
                voice_after_switch_rms = voice_after_switch_rms.max(rms(&half));
            }
        }
        assert!(
            voice_after_switch_rms < 1e-4,
            "clear_for_switch must drop queued voice ingress packets (rms={voice_after_switch_rms})"
        );

        // 3. clear_stream_for_switch drops queued stream packets for owner while preserving voice.
        for (i, p) in pkts.iter().enumerate() {
            assert!(playout.push_stream_packet_for(
                sgen,
                99,
                9901,
                (i + 20) as u16,
                (i as u32 + 20) * 960,
                p
            ));
        }
        assert!(playout.clear_stream_for_switch(sgen, 99));
        let mut stream_after_switch_rms = 0.0f32;
        for _ in 0..12 {
            if reader.pull_10ms(&mut half, true) {
                stream_after_switch_rms = stream_after_switch_rms.max(rms(&half));
            }
        }
        assert!(
            stream_after_switch_rms < 1e-4,
            "clear_stream_for_switch must drop queued stream ingress packets (rms={stream_after_switch_rms})"
        );
    }
}
