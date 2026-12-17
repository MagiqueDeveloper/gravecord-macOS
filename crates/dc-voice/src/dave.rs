//! DAVE end-to-end encryption state over `davey`'s MLS session.
//!
//! Adapted from Serein `crates/discord-voice/src/crypto.rs` (`Identity`, `Dave`),
//! MIT OR Apache-2.0. Changes: no one-to-one DM peer pinning and no identity shared with Go
//! Live streams; the validation of proposals, commits and welcomes is Serein's, unchanged.
use davey::{DaveSession, ProposalsOperationType, SigningKeyPair};
use dc_proto::voice_op::VoiceOp;
use openmls::prelude::{
    ContentType, MlsMessageBodyIn, MlsMessageIn, Proposal, ProposalOrRefType, Sender,
    SenderExtensionIndex,
    tls_codec::{DeserializeBytes, VLBytes},
};
use std::collections::VecDeque;
use std::num::NonZeroU16;
use zeroize::Zeroize;

use crate::signal::MAX_SIGNAL;

/// Discord's voice participant limit, as Serein enforces it.
pub(crate) const MAX_PARTICIPANTS: usize = 64;

fn protocol_version() -> NonZeroU16 {
    NonZeroU16::MIN // DAVE protocol version 1
}

/// Why DAVE could not decrypt an incoming frame, for anonymous drop diagnostics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DecryptFailure {
    NoDecryptor,
    UnencryptedFrame,
    NoValidCryptor,
}

impl From<davey::errors::DecryptError> for DecryptFailure {
    fn from(error: davey::errors::DecryptError) -> Self {
        use davey::errors::{DecryptError, DecryptorDecryptError};
        match error {
            DecryptError::NoDecryptorForUser => Self::NoDecryptor,
            DecryptError::DecryptionFailed(
                DecryptorDecryptError::UnencryptedWhenPassthroughDisabled,
            ) => Self::UnencryptedFrame,
            DecryptError::DecryptionFailed(DecryptorDecryptError::NoValidCryptorFound { .. }) => {
                Self::NoValidCryptor
            }
        }
    }
}

/// Ephemeral DAVE identity for one call; never persisted or formatted.
struct Identity(SigningKeyPair);
impl Drop for Identity {
    fn drop(&mut self) {
        self.0.private.zeroize();
        self.0.public.zeroize();
    }
}

/// Outcome of applying an `Op 21` (`DavePrepareTransition`) for protocol version 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PrepareOutcome {
    /// Non-zero transition prepared: send `Op 23` and keep the recovery deadline armed.
    SendReady,
    /// Transition `0` executed immediately (group is ready or entered sole-member waiting).
    Immediate,
    /// Transition `0` switched the connection to encrypted while the group is not yet ready.
    PendingGroup,
}

pub(crate) struct Dave {
    pub session: DaveSession,
    own: u64,
    participants: Vec<u64>,
    /// Clients the voice server announced as connected.
    announced: Vec<u64>,
    pub waiting: bool,
    channel: u64,
    pending: VecDeque<(u64, u16)>,
    pending_protocol: VecDeque<(u64, u16)>,
    transition_seq: u64,
    pub ready: bool,
    pub resets: u8,
    epochs: u16,
    identity: Identity,
    pending_commit: Option<Vec<u8>>,
    /// The protocol version media runs at: 0 is a Stage channel without end-to-end encryption, where media passes
    /// through untouched (`prepareSecureFramesTransition(0, 0)` then `executeSecureFramesTransition(0)` in
    /// `_handleSecureFramesInit` of module 921747), until a transition to version 1 executes.
    protocol: u16,
    /// Latched on join before Op 4 (`_latchIsStageChannel` in module 921747).
    stage: bool,
}
impl Dave {
    pub fn new(own: u64, channel: u64) -> Result<Self, &'static str> {
        let identity = Identity(SigningKeyPair::generate());
        Ok(Self {
            session: DaveSession::new(protocol_version(), own, channel, Some(&identity.0))
                .map_err(|_| "DAVE initialization failed")?,
            own,
            participants: vec![own],
            announced: vec![own],
            waiting: false,
            channel,
            pending: VecDeque::new(),
            pending_protocol: VecDeque::new(),
            transition_seq: 0,
            ready: false,
            resets: 0,
            epochs: 0,
            identity,
            pending_commit: None,
            protocol: 1,
            stage: false,
        })
    }
    /// Marks this session as a Stage channel (`_latchIsStageChannel`, module 921747).
    pub fn with_stage(mut self, stage: bool) -> Self {
        self.stage = stage;
        self
    }
    /// Op 4 named version 0 for a Stage channel: media passes through until an upgrade executes.
    pub fn start_unencrypted(&mut self) {
        self.protocol = 0;
        self.ready = true;
        self.waiting = false;
    }
    /// Permanently leaves version 0 once an upgrade to version 1 runs (module 510098
    /// `prepareSecureFramesRatchets` for id 0 and `executeSecureFramesTransition`, module 695212
    /// `SetPassthroughMode(false)`). If the MLS group is not ready yet, media waits until it is.
    pub fn require_encrypted(&mut self) {
        self.protocol = 1;
        if !self.session.is_ready() {
            self.ready = false;
        }
    }
    /// Applies an `Op 21` protocol transition to version 1. For `id == 0`, switches out of version 0
    /// immediately even when alone or before the MLS group is ready; for `id != 0`, queues the
    /// transition until `Op 22` executes it.
    pub fn prepare_transition(&mut self, id: u16) -> Result<PrepareOutcome, &'static str> {
        self.prepare_protocol(id);
        if id != 0 {
            return Ok(PrepareOutcome::SendReady);
        }
        self.require_encrypted();
        if self.session.is_ready() {
            self.execute(0)?;
            Ok(if self.settled() {
                PrepareOutcome::Immediate
            } else {
                PrepareOutcome::PendingGroup
            })
        } else if self.alone() && self.session.group().is_some() {
            self.enter_sole_member_waiting()?;
            Ok(PrepareOutcome::Immediate)
        } else {
            self.cancel_protocol(0);
            self.ready = false;
            Ok(PrepareOutcome::PendingGroup)
        }
    }
    /// Media runs without end-to-end encryption (protocol version 0).
    pub fn unencrypted(&self) -> bool {
        self.protocol == 0
    }
    /// The protocol version media runs at, as `secure_frames_protocol_version` reports it.
    pub fn protocol(&self) -> u16 {
        self.protocol
    }
    /// Media may flow: the MLS group is ready, or the call runs at version 0.
    pub fn media_ready(&self) -> bool {
        self.ready || self.unencrypted()
    }
    /// DAVE negotiation has finished and no prepared transition awaits execution.
    pub fn settled(&self) -> bool {
        self.ready && !self.transitioning()
    }
    /// Pictures and stream audio may flow: steady-state v0, or ready v1 with no half-done
    /// transition. Blocking during a half-done Stage v0 -> v1 upgrade (`Op 24` / `Op 21` / `Op 29` /
    /// `Op 30`) prevents queueing plaintext video packets into the pacer or RTX history across `Op 22`.
    pub fn media_secure(&self) -> bool {
        self.ready && !self.transitioning() && (self.unencrypted() || self.session.is_ready())
    }
    /// End-to-end encryption of one frame; untouched at version 0.
    pub fn encrypt<'a>(
        &mut self,
        media: davey::MediaType,
        codec: davey::Codec,
        packet: &'a [u8],
    ) -> Result<std::borrow::Cow<'a, [u8]>, &'static str> {
        if self.unencrypted() {
            return Ok(std::borrow::Cow::Borrowed(packet));
        }
        self.session
            .encrypt(media, codec, packet)
            .map_err(|_| "DAVE encryption failed")
    }
    /// End-to-end decryption of one frame; untouched at version 0 unless a prepared MLS ratchet
    /// can decrypt an early-switched peer's frame (matching modules 510098 and 695212).
    pub fn decrypt(
        &mut self,
        user: u64,
        media: davey::MediaType,
        packet: &[u8],
    ) -> Result<Vec<u8>, DecryptFailure> {
        if self.unencrypted() {
            if self.session.is_ready() {
                match self.session.decrypt(user, media, packet) {
                    Ok(plain) => return Ok(plain),
                    Err(
                        davey::errors::DecryptError::NoDecryptorForUser
                        | davey::errors::DecryptError::DecryptionFailed(
                            davey::errors::DecryptorDecryptError::UnencryptedWhenPassthroughDisabled,
                        ),
                    ) => {}
                    Err(error) => return Err(DecryptFailure::from(error)),
                }
            }
            return Ok(packet.to_vec());
        }
        self.session
            .decrypt(user, media, packet)
            .map_err(DecryptFailure::from)
    }
    /// Number of remote members that currently have a DAVE decryptor.
    pub fn decryptor_count(&self) -> usize {
        if !self.session.is_ready() {
            return 0;
        }
        self.session
            .get_user_ids()
            .map_or(0, |ids| ids.into_iter().filter(|&id| id != self.own).count())
    }
    pub fn contains(&self, user: u64) -> bool {
        self.participants.contains(&user)
    }
    /// Whether media signaling (`Op 5`, `Op 12`) or incoming frames for `user` are admitted:
    /// either `user` was announced (`Op 11`), or this is a Stage channel (module 921747
    /// `_shouldDropMediaEventForUser` checks `_latchIsStageChannel()`, independent of encryption).
    /// In an encrypted call (`protocol != 0`), `decrypt` still requires a DAVE decryptor for `user`
    /// so audio or video from someone without a decryptor never plays.
    pub fn admits(&self, user: u64) -> bool {
        self.stage || self.contains(user)
    }
    /// Other clients the voice server announced, for the call's debug log.
    pub fn announced_peers(&self) -> usize {
        self.announced.len().saturating_sub(1)
    }
    /// Only this device remains announced in the call.
    pub fn alone(&self) -> bool {
        self.announced.len() == 1
    }
    /// A sole announced member with no pending transition has nobody to negotiate with.
    /// Steady-state Stage v0 has `self.ready == true`, so this only becomes true for a lone
    /// v1 connection or a lone Stage v0 connection after an `Op 24` upgrade reinitialized it.
    pub fn should_wait_for_peer(&self) -> bool {
        !self.ready
            && !self.waiting
            && !self.transitioning()
            && self.alone()
            && self.session.group().is_some()
    }
    pub fn is_group_member(&self, user: u64) -> bool {
        self.session
            .get_user_ids()
            .is_some_and(|ids| ids.contains(&user))
    }
    pub fn connect(&mut self, users: &[u64]) -> Result<bool, &'static str> {
        if (users.len() > MAX_PARTICIPANTS && !self.unencrypted()) || users.contains(&0) {
            return Err("Voice participants do not match this call");
        }
        let mut next = self.participants.clone();
        for user in users {
            if !next.contains(user) {
                if next.len() == MAX_PARTICIPANTS && !self.unencrypted() {
                    return Err("Voice channel exceeds the 64 participant limit");
                }
                next.push(*user);
            }
        }
        let mut announced = self.announced.clone();
        for user in users {
            if !announced.contains(user) {
                announced.push(*user);
            }
        }
        let changed = next != self.participants || announced != self.announced;
        if changed {
            self.participants = next;
            self.announced = announced;
            self.ready = false;
            self.waiting = false;
        }
        Ok(changed)
    }
    /// A departing member: the call continues.
    pub fn disconnect(&mut self, user: u64) -> Result<bool, &'static str> {
        if user == self.own {
            return Err("Discord removed this device from the call");
        }
        let before = self.participants.len() + self.announced.len();
        // The MLS group keeps them until Discord's removal commit; pruned afterwards.
        if !self.is_group_member(user) {
            self.participants.retain(|id| *id != user);
        }
        self.announced.retain(|id| *id != user);
        let changed = before != self.participants.len() + self.announced.len();
        if changed {
            self.ready = false;
            self.waiting = false;
        }
        Ok(changed)
    }
    /// Epoch zero has no media ratchets in Davey. Remain joined without sending media.
    fn wait_for_peer(&mut self) -> Result<(), &'static str> {
        self.validate_group()?;
        if !self.alone() || self.session.epoch().is_none_or(|epoch| epoch.as_u64() != 0) {
            return Err("Unexpected sole-member DAVE transition");
        }
        self.pending.clear();
        self.pending_protocol.clear();
        self.ready = false;
        self.waiting = true;
        Ok(())
    }
    /// Transition a sole member into waiting, reinitializing a group that still contains
    /// departed peers or has advanced beyond epoch zero.
    pub fn enter_sole_member_waiting(&mut self) -> Result<(), &'static str> {
        if !self.alone() {
            return Err("Cannot enter sole member waiting with peers announced");
        }
        self.require_encrypted();
        if self.session.epoch().is_none_or(|epoch| epoch.as_u64() != 0)
            || self.validate_group().is_err()
        {
            self.reinitialize()?;
        }
        self.wait_for_peer()
    }
    pub fn reset(&mut self) -> Result<(), &'static str> {
        self.resets += 1;
        if self.resets > 3 {
            return Err("DAVE recovery limit reached; rejoin the call");
        }
        self.reinitialize()
    }
    pub fn reinitialize(&mut self) -> Result<(), &'static str> {
        self.transition_budget()?;
        self.ready = false;
        self.waiting = false;
        self.pending.clear();
        self.pending_commit = None;
        self.session
            .reinit(
                protocol_version(),
                self.own,
                self.channel,
                Some(&self.identity.0),
            )
            .map_err(|_| "DAVE reset failed")?;
        self.prune();
        Ok(())
    }
    /// Op 26: the op byte followed by the raw TLS KeyPackage, as libdave sends it.
    pub fn key_package(&mut self) -> Result<Vec<u8>, &'static str> {
        let package = self
            .session
            .create_key_package()
            .map_err(|_| "DAVE key package failed")?;
        Ok(dc_proto::voice_op::binary_frame(
            VoiceOp::MlsKeyPackage,
            &package,
        ))
    }
    /// Op 27 in; an op 28 commit (and welcome) frame out when we commit.
    pub fn proposals(&mut self, payload: &[u8]) -> Result<Option<Vec<u8>>, &'static str> {
        if payload.len() > MAX_SIGNAL {
            return Err("DAVE proposals exceed the signaling budget");
        }
        // Initial group creation ignores proposals until the external sender has
        // established our local group.
        if self.session.group().is_none() {
            return Ok(None);
        }
        let (&operation, data) = payload.split_first().ok_or("Truncated DAVE proposal")?;
        let operation = match operation {
            0 => ProposalsOperationType::APPEND,
            1 => ProposalsOperationType::REVOKE,
            _ => return Err("Unsupported DAVE proposal operation"),
        };
        if operation == ProposalsOperationType::APPEND {
            let wire: VLBytes = VLBytes::tls_deserialize_exact_bytes(data)
                .map_err(|_| "Invalid DAVE proposal vector")?;
            let mut remaining = wire.as_slice();
            let mut count = 0;
            while !remaining.is_empty() {
                count += 1;
                if count > MAX_PARTICIPANTS * 2 {
                    return Err("Too many DAVE proposals");
                }
                let (message, rest) = MlsMessageIn::tls_deserialize_bytes(remaining)
                    .map_err(|_| "Invalid MLS proposal message")?;
                remaining = rest;
                let MlsMessageBodyIn::PublicMessage(public) = message.extract() else {
                    return Err("DAVE requires external public proposals");
                };
                if *public.sender() != Sender::External(SenderExtensionIndex::new(0))
                    || public.content_type() != ContentType::Proposal
                {
                    return Err("DAVE proposal was not sent by the external sender");
                }
            }
        }
        let result = self
            .session
            .process_proposals(operation, data, Some(&self.participants))
            .map_err(|_| "DAVE proposal validation failed")?;
        if let Some(group) = self.session.group()
            && (group.pending_proposals().count() > MAX_PARTICIPANTS * 2
                || group.pending_proposals().any(|p| {
                    !matches!(p.proposal(), Proposal::Add(_) | Proposal::Remove(_))
                        || *p.sender() != Sender::External(SenderExtensionIndex::new(0))
                        || p.proposal_or_ref_type() != ProposalOrRefType::Reference
                }))
        {
            return Err("Disallowed DAVE proposal");
        }
        match result {
            Some(result) => {
                self.pending_commit = Some(result.commit.clone());
                let mut frame = vec![VoiceOp::MlsCommitWelcome as u8];
                frame.extend(result.commit);
                if let Some(welcome) = result.welcome {
                    frame.extend(welcome);
                }
                if frame.len() > MAX_SIGNAL {
                    return Err("DAVE response exceeds call budget");
                }
                Ok(Some(frame))
            }
            None => {
                self.pending_commit = None;
                Ok(None)
            }
        }
    }
    /// Op 29 (announce commit) or 30 (welcome); returns `Ok(Some(transition_id))` when applied, or
    /// `Ok(None)` when an Op 29 commit arrived before we joined a group and must be ignored.
    pub fn group_changed(&mut self, opcode: u8, payload: &[u8]) -> Result<Option<u16>, &'static str> {
        if payload.len() < 3 || payload.len() > MAX_SIGNAL {
            return Err("Truncated DAVE group transition");
        }
        if opcode == VoiceOp::MlsPrepareCommitTransition as u8 {
            let awaiting_group = matches!(
                self.session.status(),
                davey::SessionStatus::INACTIVE | davey::SessionStatus::PENDING
            );
            let other_initial_commit = self.session.status() == davey::SessionStatus::AWAITING_RESPONSE
                && self.session.epoch().is_some_and(|epoch| epoch.as_u64() == 0)
                && !self.session.is_ready()
                && self.pending_commit.as_deref() != Some(&payload[2..]);
            if awaiting_group || other_initial_commit {
                // Modules 510098 `prepareMLSCommitTransition` and 695212 (libdave `Session::ProcessCommit`):
                // ignore commits before joining an active group so our key package stays intact for Welcome.
                return Ok(None);
            }
        }
        // Davey keeps the previous epoch's decryption keys for ten seconds, so an
        // established call keeps its media flowing through a member change.
        let was_ready = self.ready;
        self.ready = false;
        self.waiting = false;
        self.transition_budget()?;
        let transition = u16::from_be_bytes([payload[0], payload[1]]);
        if opcode == VoiceOp::MlsPrepareCommitTransition as u8 {
            if self
                .session
                .epoch()
                .is_some_and(|epoch| epoch.as_u64() == 0)
                && self.pending_commit.as_deref() != Some(&payload[2..])
            {
                return Err("Initial DAVE commit differs from the locally proposed commit");
            }
            self.session
                .process_commit(&payload[2..])
                .map_err(|_| "DAVE commit validation failed")?;
        } else {
            self.session
                .process_welcome(&payload[2..])
                .map_err(|_| "DAVE welcome validation failed")?;
        }
        self.validate_group()?;
        self.pending_commit = None;
        self.prune();
        self.transition_seq = self.transition_seq.wrapping_add(1);
        Self::push_transition(&mut self.pending, self.transition_seq, transition);
        if transition == 0 {
            self.execute(transition)?;
        } else {
            self.ready = was_ready;
        }
        Ok(Some(transition))
    }
    /// Departed members stay authenticated only while the MLS group still contains them.
    fn prune(&mut self) {
        let members = self.session.get_user_ids().unwrap_or_default();
        let own = self.own;
        let announced = &self.announced;
        self.participants
            .retain(|id| *id == own || announced.contains(id) || members.contains(id));
    }
    fn transition_budget(&mut self) -> Result<(), &'static str> {
        self.epochs = self
            .epochs
            .checked_add(1)
            .ok_or("Call key transition budget exhausted")?;
        // Serein caps long-lived MLS storage at 1024 transitions; a rejoin starts fresh.
        if self.epochs > 1024 {
            return Err("Call key transition budget exhausted; rejoin the call");
        }
        Ok(())
    }
    fn validate_group(&self) -> Result<(), &'static str> {
        let group = self.session.group().ok_or("DAVE group is missing")?;
        let ids = self
            .session
            .get_user_ids()
            .ok_or("DAVE members are missing")?;
        if group.group_id().as_slice() != self.channel.to_be_bytes()
            || ids.is_empty()
            || ids.len() > MAX_PARTICIPANTS
            || !ids.contains(&self.own)
            || ids.iter().any(|id| !self.contains(*id))
            || ids.iter().enumerate().any(|(i, id)| ids[..i].contains(id))
        {
            return Err("DAVE group does not match the authenticated call participants");
        }
        Ok(())
    }
    /// Group transitions taken so far, for the log.
    pub fn epochs(&self) -> u16 {
        self.epochs
    }
    /// A transition Discord has prepared but not yet executed.
    pub fn transitioning(&self) -> bool {
        !self.pending.is_empty() || !self.pending_protocol.is_empty()
    }
    fn push_transition(queue: &mut VecDeque<(u64, u16)>, seq: u64, id: u16) {
        queue.retain(|&(_, existing)| existing != id);
        if queue.len() >= MAX_PARTICIPANTS {
            queue.pop_front();
        }
        queue.push_back((seq, id));
    }
    /// Serein, unverified: Discord can prepare protocol version 1 before the MLS group exists.
    pub fn prepare_protocol(&mut self, id: u16) {
        self.transition_seq = self.transition_seq.wrapping_add(1);
        Self::push_transition(&mut self.pending_protocol, self.transition_seq, id);
    }
    pub fn cancel_protocol(&mut self, id: u16) {
        self.pending_protocol.retain(|&(_, existing)| existing != id);
    }
    /// Executes a prepared transition (module 510098 `executeSecureFramesTransition`, module 31595
    /// wrapping window). Unknown IDs are logged and ignored without resetting decryptors.
    /// Epochs only advance, so executing a transition also retires any transition prepared at or
    /// before it (in preparation order, safe across 16-bit ID wraparound).
    pub fn execute(&mut self, id: u16) -> Result<bool, &'static str> {
        let protocol_seq = self
            .pending_protocol
            .iter()
            .find(|&&(_, existing)| existing == id)
            .map(|&(seq, _)| seq);
        let mls_seq = self
            .pending
            .iter()
            .find(|&&(_, existing)| existing == id)
            .map(|&(seq, _)| seq);
        let Some(cutoff) = protocol_seq.max(mls_seq) else {
            tracing::warn!(transition = id, "DAVE transition id not found, ignoring");
            return Ok(false);
        };
        let is_protocol = protocol_seq.is_some();
        let is_mls = mls_seq.is_some();
        while self.pending.front().is_some_and(|&(seq, _)| seq <= cutoff) {
            self.pending.pop_front();
        }
        while self
            .pending_protocol
            .front()
            .is_some_and(|&(seq, _)| seq <= cutoff)
        {
            self.pending_protocol.pop_front();
        }
        if is_protocol {
            self.require_encrypted();
        }
        if !self.session.is_ready() {
            return if is_protocol {
                Ok(true)
            } else {
                Err("Unexpected DAVE encryption transition")
            };
        }
        if !is_mls && !self.pending.is_empty() {
            return Ok(true);
        }
        self.validate_group()?;
        self.ready = true;
        // The upgrade of a Stage channel that started at version 0 (only version 1 is ever prepared here).
        self.protocol = 1;
        Ok(true)
    }
}

impl Drop for Dave {
    fn drop(&mut self) {
        let _ = self.session.reset();
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use openmls::prelude::tls_codec::Serialize as _;
    use openmls::prelude::*;
    use openmls_basic_credential::SignatureKeyPair;
    use openmls_rust_crypto::OpenMlsRustCrypto;

    impl Dave {
        pub(crate) fn test_external_sender() -> Vec<u8> {
            TestDelivery::new().external
        }

        pub(crate) fn test_established_pair(channel: u64) -> (Self, Self) {
            let server = TestDelivery::new();
            let mut alice = Self::new(1, channel).unwrap();
            let mut bob = Self::new(2, channel).unwrap();
            alice.session.set_external_sender(&server.external).unwrap();
            bob.session.set_external_sender(&server.external).unwrap();
            alice.connect(&[1, 2]).unwrap();
            bob.connect(&[1, 2]).unwrap();
            let bob_pkg = bob.key_package().unwrap();
            let (commit, welcome) = server.add(&mut alice, &bob_pkg);
            let id = 1u16.to_be_bytes();
            assert_eq!(
                bob.group_changed(30, &[&id[..], &welcome].concat()),
                Ok(Some(1))
            );
            assert_eq!(
                alice.group_changed(29, &[&id[..], &commit].concat()),
                Ok(Some(1))
            );
            alice.execute(1).unwrap();
            bob.execute(1).unwrap();
            (alice, bob)
        }

        /// Stage v0 member (`bob`) that prepared protocol transition 5 and then received an MLS
        /// welcome for transition 6 before either executed (Sequence D).
        pub(crate) fn test_established_pair_for_stage_sequence_d(channel: u64) -> (Self, Self) {
            let server = TestDelivery::new();
            let mut alice = Self::new(1, channel).unwrap().with_stage(true);
            let mut bob = Self::new(2, channel).unwrap().with_stage(true);
            alice.session.set_external_sender(&server.external).unwrap();
            bob.start_unencrypted();
            bob.session.set_external_sender(&server.external).unwrap();
            alice.connect(&[1, 2]).unwrap();
            bob.connect(&[1, 2]).unwrap();
            bob.ready = true;
            bob.prepare_protocol(5);
            let bob_pkg = bob.key_package().unwrap();
            let (_commit, welcome) = server.add(&mut alice, &bob_pkg);
            let id6 = 6u16.to_be_bytes();
            assert_eq!(
                bob.group_changed(30, &[&id6[..], &welcome].concat()),
                Ok(Some(6))
            );
            (bob, alice)
        }

        /// Stage v0 member (`bob`) that ran `Op 24` (`reinitialize`) and received an MLS welcome
        /// for `transition_id` (not yet executed).
        pub(crate) fn test_stage_upgrade_prepared_pair(
            channel: u64,
            transition_id: u16,
        ) -> (Self, Self) {
            let server = TestDelivery::new();
            let mut alice = Self::new(1, channel).unwrap().with_stage(true);
            let mut bob = Self::new(2, channel).unwrap().with_stage(true);
            alice.session.set_external_sender(&server.external).unwrap();
            bob.start_unencrypted();
            bob.session.set_external_sender(&server.external).unwrap();
            alice.connect(&[1, 2]).unwrap();
            bob.connect(&[1, 2]).unwrap();
            bob.ready = true;
            bob.reinitialize().unwrap();
            let bob_pkg = bob.key_package().unwrap();
            let (commit, welcome) = server.add(&mut alice, &bob_pkg);
            let id = transition_id.to_be_bytes();
            assert_eq!(
                alice.group_changed(29, &[&id[..], &commit].concat()),
                Ok(Some(transition_id))
            );
            assert_eq!(alice.execute(transition_id), Ok(true));
            assert_eq!(
                bob.group_changed(30, &[&id[..], &welcome].concat()),
                Ok(Some(transition_id))
            );
            (bob, alice)
        }
    }

    pub(crate) struct TestDelivery {
        signer: SignatureKeyPair,
        pub(crate) external: Vec<u8>,
    }

    impl TestDelivery {
        pub(crate) fn new() -> Self {
            let signer = SignatureKeyPair::new(SignatureScheme::ECDSA_SECP256R1_SHA256).unwrap();
            let external = ExternalSender::new(
                signer.public().to_vec().into(),
                BasicCredential::new(b"local test voice server".to_vec()).into(),
            )
            .tls_serialize_detached()
            .unwrap();
            Self { signer, external }
        }

        pub(crate) fn add(&self, committer: &mut Dave, key_package: &[u8]) -> (Vec<u8>, Vec<u8>) {
            assert_eq!(key_package[0], 26);
            let package = KeyPackageIn::tls_deserialize_exact_bytes(&key_package[1..]).unwrap();
            let provider = OpenMlsRustCrypto::default();
            let package = package
                .validate(provider.crypto(), ProtocolVersion::Mls10)
                .unwrap();
            let group = committer.session.group().unwrap();
            let proposal = ExternalProposal::new_add::<OpenMlsRustCrypto>(
                package,
                group.group_id().clone(),
                group.epoch(),
                &self.signer,
                SenderExtensionIndex::new(0),
            )
            .unwrap()
            .tls_serialize_detached()
            .unwrap();
            let mut payload = vec![0];
            payload.extend(VLBytes::new(proposal).tls_serialize_detached().unwrap());
            let result = committer.proposals(&payload).unwrap().unwrap();
            assert_eq!(result[0], 28);
            let (_, welcome) = MlsMessageIn::tls_deserialize_bytes(&result[1..]).unwrap();
            let commit_len = result.len() - 1 - welcome.len();
            (result[1..1 + commit_len].to_vec(), welcome.to_vec())
        }

        pub(crate) fn remove(&self, committer: &mut Dave, user: u64) -> Vec<u8> {
            let group = committer.session.group().unwrap();
            let target = group
                .members()
                .find(|member| {
                    member
                        .credential
                        .serialized_content()
                        .try_into()
                        .ok()
                        .map(u64::from_be_bytes)
                        == Some(user)
                })
                .expect("removed user must be in MLS group")
                .index;
            let proposal = ExternalProposal::new_remove::<OpenMlsRustCrypto>(
                target,
                group.group_id().clone(),
                group.epoch(),
                &self.signer,
                SenderExtensionIndex::new(0),
            )
            .unwrap()
            .tls_serialize_detached()
            .unwrap();
            let mut payload = vec![0];
            payload.extend(VLBytes::new(proposal).tls_serialize_detached().unwrap());
            let result = committer.proposals(&payload).unwrap().unwrap();
            assert_eq!(result[0], 28);
            result[1..].to_vec()
        }
    }

    #[test]
    fn commit_received_while_pending_welcome_is_ignored_without_losing_key_package() {
        let server = TestDelivery::new();
        let mut alice = Dave::new(1, 9).unwrap();
        let mut bob = Dave::new(2, 9).unwrap();
        alice.session.set_external_sender(&server.external).unwrap();
        bob.session.set_external_sender(&server.external).unwrap();
        alice.connect(&[1, 2]).unwrap();
        bob.connect(&[1, 2]).unwrap();
        let bob_pkg = bob.key_package().unwrap();
        let (commit, welcome) = server.add(&mut alice, &bob_pkg);
        let id = 7u16.to_be_bytes();
        // Bob is still PENDING (awaiting Welcome) when the SFU broadcasts Op 29 for transition 7.
        // Without ignoring it, session.rs sends Op 31 and resets Bob's key package so Op 30 fails.
        let commit_res = bob.group_changed(29, &[&id[..], &commit].concat());
        assert_eq!(
            commit_res,
            Ok(None),
            "pending member must ignore Op 29 commit"
        );
        assert_eq!(bob.epochs(), 0);
        assert!(!bob.transitioning());
        // The Welcome that follows must succeed using Bob's intact key package.
        assert_eq!(
            bob.group_changed(30, &[&id[..], &welcome].concat()),
            Ok(Some(7))
        );
        bob.execute(7).unwrap();
        assert!(bob.ready);
        assert_eq!(
            alice.group_changed(29, &[&id[..], &commit].concat()),
            Ok(Some(7))
        );
        alice.execute(7).unwrap();
        let encrypted = alice
            .encrypt(davey::MediaType::AUDIO, davey::Codec::OPUS, &[1, 2, 3, 4])
            .unwrap();
        let decrypted = bob
            .decrypt(1, davey::MediaType::AUDIO, &encrypted)
            .unwrap();
        assert_eq!(decrypted, vec![1, 2, 3, 4]);
    }

    #[test]
    fn other_peers_epoch_zero_commit_while_awaiting_response_is_ignored_and_broken_active_commit_recovers() {
        let server = TestDelivery::new();
        let mut alice = Dave::new(1, 9).unwrap();
        let mut bob = Dave::new(2, 9).unwrap();
        alice.session.set_external_sender(&server.external).unwrap();
        bob.session.set_external_sender(&server.external).unwrap();
        alice.connect(&[1, 2]).unwrap();
        bob.connect(&[1, 2]).unwrap();
        let alice_pkg = alice.key_package().unwrap();
        let bob_pkg = bob.key_package().unwrap();

        // Both Alice and Bob propose commits from epoch 0 (simultaneous join / Op 24 race).
        let (alice_commit, alice_welcome) = server.add(&mut alice, &bob_pkg);
        let (_bob_commit, _bob_welcome) = server.add(&mut bob, &alice_pkg);
        assert_eq!(bob.session.status(), davey::SessionStatus::AWAITING_RESPONSE);
        assert_eq!(bob.session.epoch().map(|e| e.as_u64()), Some(0));
        assert!(!bob.session.is_ready());

        // SFU picks Alice's commit and broadcasts Op 29 to Bob before Op 30 Welcome.
        let id = 7u16.to_be_bytes();
        assert_eq!(
            bob.group_changed(29, &[&id[..], &alice_commit].concat()),
            Ok(None),
            "another peer's epoch-0 commit while AWAITING_RESPONSE must be ignored"
        );
        assert_eq!(bob.epochs(), 0);
        assert!(!bob.transitioning());

        // The Welcome that follows must still join the group using Bob's intact key package.
        assert_eq!(
            bob.group_changed(30, &[&id[..], &alice_welcome].concat()),
            Ok(Some(7))
        );
        bob.execute(7).unwrap();
        assert!(bob.ready);
        assert_eq!(
            alice.group_changed(29, &[&id[..], &alice_commit].concat()),
            Ok(Some(7))
        );
        alice.execute(7).unwrap();

        let encrypted = alice
            .encrypt(davey::MediaType::AUDIO, davey::Codec::OPUS, &[5, 6, 7, 8])
            .unwrap();
        assert_eq!(
            bob.decrypt(1, davey::MediaType::AUDIO, &encrypted).unwrap(),
            vec![5, 6, 7, 8]
        );

        // Once established (epoch > 0), a broken commit must still return Err to trigger recovery.
        let id8 = 8u16.to_be_bytes();
        assert!(
            bob.group_changed(29, &[&id8[..], &[0xde, 0xad, 0xbe, 0xef]].concat())
                .is_err(),
            "broken commit in an established group must still fail for recovery"
        );
    }

    #[test]
    fn overlapping_transitions_execute_and_unknown_execute_is_ignored() {
        let server = TestDelivery::new();
        let mut alice = Dave::new(1, 9).unwrap();
        let mut bob = Dave::new(2, 9).unwrap();
        let mut carol = Dave::new(3, 9).unwrap();
        alice.session.set_external_sender(&server.external).unwrap();
        bob.session.set_external_sender(&server.external).unwrap();
        carol.session.set_external_sender(&server.external).unwrap();
        alice.connect(&[1, 2, 3]).unwrap();
        bob.connect(&[1, 2, 3]).unwrap();
        carol.connect(&[1, 2, 3]).unwrap();

        // Transition 5 adds Bob.
        let bob_pkg = bob.key_package().unwrap();
        let (commit5, welcome5) = server.add(&mut alice, &bob_pkg);
        let id5 = 5u16.to_be_bytes();
        alice
            .group_changed(29, &[&id5[..], &commit5].concat())
            .unwrap();
        bob.group_changed(30, &[&id5[..], &welcome5].concat())
            .unwrap();

        // Before Op 22 (5) executes, transition 6 adds Carol (overlapping transition).
        let carol_pkg = carol.key_package().unwrap();
        let group = alice.session.group().unwrap();
        let package = KeyPackageIn::tls_deserialize_exact_bytes(&carol_pkg[1..])
            .unwrap()
            .validate(OpenMlsRustCrypto::default().crypto(), ProtocolVersion::Mls10)
            .unwrap();
        let proposal = ExternalProposal::new_add::<OpenMlsRustCrypto>(
            package,
            group.group_id().clone(),
            group.epoch(),
            &server.signer,
            SenderExtensionIndex::new(0),
        )
        .unwrap()
        .tls_serialize_detached()
        .unwrap();
        let mut prop_payload = vec![0];
        prop_payload.extend(VLBytes::new(proposal).tls_serialize_detached().unwrap());
        let commit_welcome6 = alice.proposals(&prop_payload).unwrap().unwrap();
        // Bob must also hold the proposal that Alice's commit references.
        let _ = bob.proposals(&prop_payload).unwrap();
        let (_, welcome6) = MlsMessageIn::tls_deserialize_bytes(&commit_welcome6[1..]).unwrap();
        let commit6_len = commit_welcome6.len() - 1 - welcome6.len();
        let commit6 = &commit_welcome6[1..1 + commit6_len];
        let id6 = 6u16.to_be_bytes();
        alice
            .group_changed(29, &[&id6[..], commit6].concat())
            .unwrap();
        bob.group_changed(29, &[&id6[..], commit6].concat())
            .unwrap();

        // Executing transition 5 must still succeed even though transition 6 was prepared.
        assert_eq!(bob.execute(5), Ok(true), "transition 5 must not be overwritten");
        assert_eq!(bob.execute(6), Ok(true), "transition 6 must execute");
        assert!(bob.ready && !bob.transitioning());

        // An unknown transition id (e.g. from an earlier ignored commit) must be ignored without error.
        assert_eq!(bob.execute(99), Ok(false), "unknown transition id must be ignored");
        assert!(bob.ready);

        alice.execute(5).unwrap();
        alice.execute(6).unwrap();
        let encrypted = alice
            .encrypt(davey::MediaType::AUDIO, davey::Codec::OPUS, &[9, 8, 7])
            .unwrap();
        assert_eq!(
            bob.decrypt(1, davey::MediaType::AUDIO, &encrypted).unwrap(),
            vec![9, 8, 7]
        );
    }

    #[test]
    fn superseded_transition_retires_earlier_ids_across_wraparound_and_keeps_lists_separate() {
        let server = TestDelivery::new();
        let mut alice = Dave::new(1, 9).unwrap();
        let mut bob = Dave::new(2, 9).unwrap();
        let mut carol = Dave::new(3, 9).unwrap();
        let mut dave_peer = Dave::new(4, 9).unwrap();
        for peer in [&mut alice, &mut bob, &mut carol, &mut dave_peer] {
            peer.session.set_external_sender(&server.external).unwrap();
            peer.connect(&[1, 2, 3, 4]).unwrap();
        }

        // Transition 5 adds Bob, then transition 6 adds Carol before Op 22 (5) ever arrives.
        let bob_pkg = bob.key_package().unwrap();
        let (commit5, welcome5) = server.add(&mut alice, &bob_pkg);
        let id5 = 5u16.to_be_bytes();
        alice
            .group_changed(29, &[&id5[..], &commit5].concat())
            .unwrap();
        bob.group_changed(30, &[&id5[..], &welcome5].concat())
            .unwrap();

        let carol_pkg = carol.key_package().unwrap();
        let group = alice.session.group().unwrap();
        let package = KeyPackageIn::tls_deserialize_exact_bytes(&carol_pkg[1..])
            .unwrap()
            .validate(OpenMlsRustCrypto::default().crypto(), ProtocolVersion::Mls10)
            .unwrap();
        let proposal = ExternalProposal::new_add::<OpenMlsRustCrypto>(
            package,
            group.group_id().clone(),
            group.epoch(),
            &server.signer,
            SenderExtensionIndex::new(0),
        )
        .unwrap()
        .tls_serialize_detached()
        .unwrap();
        let mut prop_payload = vec![0];
        prop_payload.extend(VLBytes::new(proposal).tls_serialize_detached().unwrap());
        let commit_welcome6 = alice.proposals(&prop_payload).unwrap().unwrap();
        let _ = bob.proposals(&prop_payload).unwrap();
        let (_, welcome6) = MlsMessageIn::tls_deserialize_bytes(&commit_welcome6[1..]).unwrap();
        let commit6 = &commit_welcome6[1..commit_welcome6.len() - welcome6.len()];
        let id6 = 6u16.to_be_bytes();
        alice
            .group_changed(29, &[&id6[..], commit6].concat())
            .unwrap();
        bob.group_changed(29, &[&id6[..], commit6].concat())
            .unwrap();

        // Only transition 6 executes (5 was superseded): neither sender nor receiver stays blocked.
        assert_eq!(alice.execute(6), Ok(true));
        assert_eq!(bob.execute(6), Ok(true));
        assert!(
            alice.media_secure() && !alice.transitioning() && alice.settled(),
            "superseded transition 5 must not leave sender blocked"
        );
        assert!(
            bob.media_secure() && !bob.transitioning() && bob.settled(),
            "superseded transition 5 must not leave receiver blocked"
        );
        let frame = alice
            .encrypt(davey::MediaType::VIDEO, davey::Codec::H264, &[11, 22, 33])
            .unwrap();
        assert_eq!(
            bob.decrypt(1, davey::MediaType::VIDEO, &frame).unwrap(),
            vec![11, 22, 33]
        );

        // 16-bit wraparound: prepare 65535 (protocol) and 1 (MLS adding Dave), then execute only 1.
        // Also verify separate lists: preparing protocol 10 before MLS 11 and executing only 10 leaves 11 pending.
        let dave_pkg = dave_peer.key_package().unwrap();
        let group = alice.session.group().unwrap();
        let package = KeyPackageIn::tls_deserialize_exact_bytes(&dave_pkg[1..])
            .unwrap()
            .validate(OpenMlsRustCrypto::default().crypto(), ProtocolVersion::Mls10)
            .unwrap();
        let proposal = ExternalProposal::new_add::<OpenMlsRustCrypto>(
            package,
            group.group_id().clone(),
            group.epoch(),
            &server.signer,
            SenderExtensionIndex::new(0),
        )
        .unwrap()
        .tls_serialize_detached()
        .unwrap();
        let mut prop_payload = vec![0];
        prop_payload.extend(VLBytes::new(proposal).tls_serialize_detached().unwrap());
        let commit_welcome_wrap = alice.proposals(&prop_payload).unwrap().unwrap();
        let _ = bob.proposals(&prop_payload).unwrap();
        let (_, welcome_wrap) =
            MlsMessageIn::tls_deserialize_bytes(&commit_welcome_wrap[1..]).unwrap();
        let commit_wrap = &commit_welcome_wrap[1..commit_welcome_wrap.len() - welcome_wrap.len()];

        // Prepare protocol 65535, then MLS 1: executing 65535 alone must NOT retire newer MLS 1.
        alice.prepare_protocol(u16::MAX);
        let id_wrap = 1u16.to_be_bytes();
        alice
            .group_changed(29, &[&id_wrap[..], commit_wrap].concat())
            .unwrap();
        assert_eq!(alice.execute(u16::MAX), Ok(true));
        assert!(
            alice.transitioning(),
            "executing earlier protocol transition must leave newer MLS transition pending"
        );
        assert_eq!(alice.execute(1), Ok(true));
        assert!(alice.media_secure() && !alice.transitioning());

        // On Bob: prepare MLS 65535 (via protocol + MLS wraparound), then execute only 1 -> both retired.
        bob.prepare_protocol(u16::MAX);
        bob.group_changed(29, &[&id_wrap[..], commit_wrap].concat())
            .unwrap();
        assert_eq!(bob.execute(1), Ok(true));
        assert!(
            bob.media_secure() && !bob.transitioning(),
            "executing wrapped id 1 must retire earlier prepared id 65535"
        );

        // An unexecuted earlier MLS transition followed by a protocol transition that executes must also clear.
        let mut stage_peer = Dave::new(5, 9).unwrap();
        stage_peer.start_unencrypted();
        stage_peer.session.set_external_sender(&server.external).unwrap();
        stage_peer.connect(&[1, 2, 3, 4, 5]).unwrap();
        alice.connect(&[5]).unwrap();
        stage_peer.reinitialize().unwrap();
        let stage_pkg = stage_peer.key_package().unwrap();
        let (commit_stage, welcome_stage) = server.add(&mut alice, &stage_pkg);
        let _ = commit_stage;
        let id_old = 65535u16.to_be_bytes();
        stage_peer
            .group_changed(30, &[&id_old[..], &welcome_stage].concat())
            .unwrap();
        stage_peer.prepare_protocol(7);
        assert_eq!(stage_peer.execute(7), Ok(true));
        assert!(
            stage_peer.ready && stage_peer.protocol() == 1 && !stage_peer.transitioning(),
            "executing later protocol transition must retire earlier unexecuted MLS transition"
        );
    }

    #[test]
    fn key_package_frame_and_failed_transitions_stay_closed() {
        let mut dave = Dave::new(1, 3).unwrap();
        assert!(!dave.ready);
        assert_eq!(dave.execute(0), Ok(false), "nothing was prepared");
        assert!(!dave.ready);
        // Op 26, then the TLS KeyPackage: MLS 1.0 (0x0001), DAVE ciphersuite 2 (P-256).
        let package = dave.key_package().unwrap();
        assert_eq!(&package[..5], &[26, 0, 1, 0, 2]);
        assert!(
            dave.group_changed(30, &[0, 0, 0]).is_err(),
            "garbage welcome"
        );
        assert!(!dave.ready);
        assert!(
            dave.disconnect(1).is_err(),
            "removing ourselves ends the call"
        );
    }

    #[test]
    fn version_zero_passes_media_through_until_an_upgrade() {
        let mut dave = Dave::new(1, 3).unwrap();
        assert!(!dave.media_ready() && !dave.media_secure());
        assert!(
            dave.encrypt(davey::MediaType::AUDIO, davey::Codec::OPUS, &[1, 2, 3])
                .is_err()
        );
        dave.start_unencrypted();
        assert!(dave.media_ready() && dave.media_secure() && dave.protocol() == 0);
        let sent = dave
            .encrypt(davey::MediaType::AUDIO, davey::Codec::OPUS, &[1, 2, 3])
            .unwrap();
        assert_eq!(&*sent, &[1, 2, 3]);
        assert_eq!(
            dave.decrypt(2, davey::MediaType::VIDEO, &[9, 8]).unwrap(),
            vec![9, 8]
        );
        // Preparing the upgrade's first epoch keeps media flowing at version 0.
        dave.reinitialize().unwrap();
        assert!(dave.media_ready() && dave.unencrypted());
    }

    #[test]
    fn roster_changes_are_bounded_and_reset_readiness() {
        let mut dave = Dave::new(1, 3).unwrap();
        assert!(dave.alone());
        assert!(dave.connect(&[2, 4]).unwrap());
        assert!(!dave.connect(&[2]).unwrap(), "already announced");
        assert!(dave.contains(4) && !dave.alone());
        assert!(dave.connect(&[0]).is_err());
        assert!(dave.disconnect(4).unwrap());
        assert!(!dave.contains(4), "not in the MLS group, so pruned at once");
        let crowd: Vec<u64> = (10..10 + MAX_PARTICIPANTS as u64).collect();
        assert!(dave.connect(&crowd).is_err(), "65 participants");
    }

    #[test]
    fn stage_channel_admits_before_op4_and_encrypted_still_rejects_without_decryptor() {
        let server = TestDelivery::new();
        // Stage channel before Op 4: protocol starts at 1 (not unencrypted yet), no Op 11 yet.
        let mut stage_dave = Dave::new(1, 9).unwrap().with_stage(true);
        assert!(
            stage_dave.admits(2),
            "stage channel must admit Op 5/12 for unannounced speaker before Op 4 (module 921747)"
        );
        assert!(
            stage_dave
                .decrypt(2, davey::MediaType::AUDIO, &[1, 2, 3, 4])
                .is_err(),
            "audio from someone without a decryptor must never play while encrypted"
        );

        // Non-stage channel must still drop unannounced users.
        let voice_dave = Dave::new(1, 9).unwrap();
        assert!(!voice_dave.admits(2));

        // Encrypted (v1) Stage channel with Alice (1) and Bob (2) in MLS group, Carol (3) without decryptor.
        let mut bob = Dave::new(2, 9).unwrap().with_stage(true);
        stage_dave
            .session
            .set_external_sender(&server.external)
            .unwrap();
        bob.session.set_external_sender(&server.external).unwrap();
        stage_dave.connect(&[1, 2]).unwrap();
        bob.connect(&[1, 2]).unwrap();
        let bob_pkg = bob.key_package().unwrap();
        let (commit, welcome) = server.add(&mut stage_dave, &bob_pkg);
        let id = 1u16.to_be_bytes();
        stage_dave
            .group_changed(29, &[&id[..], &commit].concat())
            .unwrap();
        bob.group_changed(30, &[&id[..], &welcome].concat())
            .unwrap();
        stage_dave.execute(1).unwrap();
        bob.execute(1).unwrap();
        assert!(bob.admits(3), "encrypted stage channel still admits Op 5/12 for Carol");
        assert!(
            bob.decrypt(3, davey::MediaType::AUDIO, &[9, 8, 7, 6])
                .is_err(),
            "encrypted stage channel must never play audio from Carol without a decryptor"
        );
    }

    #[test]
    fn decrypt_failure_reasons_and_decryptor_count_are_reported() {
        let server = TestDelivery::new();
        let mut alice = Dave::new(1, 9).unwrap();
        let mut bob = Dave::new(2, 9).unwrap();
        assert_eq!(bob.decryptor_count(), 0);
        alice.session.set_external_sender(&server.external).unwrap();
        bob.session.set_external_sender(&server.external).unwrap();
        alice.connect(&[1, 2]).unwrap();
        bob.connect(&[1, 2]).unwrap();
        let bob_pkg = bob.key_package().unwrap();
        let (commit, welcome) = server.add(&mut alice, &bob_pkg);
        let id = 1u16.to_be_bytes();
        alice
            .group_changed(29, &[&id[..], &commit].concat())
            .unwrap();
        bob.group_changed(30, &[&id[..], &welcome].concat())
            .unwrap();
        alice.execute(1).unwrap();
        bob.execute(1).unwrap();
        assert_eq!(bob.decryptor_count(), 1);
        assert_eq!(
            bob.decrypt(1, davey::MediaType::AUDIO, &[10, 20, 30, 40]),
            Err(DecryptFailure::UnencryptedFrame)
        );
        assert_eq!(
            bob.decrypt(999, davey::MediaType::AUDIO, &[10, 20, 30, 40]),
            Err(DecryptFailure::NoDecryptor)
        );
    }

    #[test]
    fn stage_upgrade_sequences_a_b_d_leave_version_zero_immediately() {
        let server = TestDelivery::new();

        // Sequence A: Op 21 (v1, id != 0) then Op 22 (id) before MLS group is ready.
        {
            let mut dave = Dave::new(1, 9).unwrap().with_stage(true);
            dave.start_unencrypted();
            dave.prepare_protocol(5);
            assert_eq!(dave.execute(5), Ok(true));
            assert_eq!(dave.protocol(), 1, "Sequence A must switch protocol to 1");
            assert!(!dave.unencrypted(), "Sequence A must not remain unencrypted");
            assert!(!dave.media_ready(), "Sequence A must hold media until MLS is ready");
            assert!(!dave.media_secure(), "Sequence A must block video until MLS is ready");
            assert!(!dave.settled(), "Sequence A must keep recovery deadline armed");
            assert!(
                dave.encrypt(davey::MediaType::AUDIO, davey::Codec::OPUS, &[1, 2, 3])
                    .is_err(),
                "Sequence A must refuse unencrypted send"
            );
            assert!(
                dave.decrypt(2, davey::MediaType::AUDIO, &[1, 2, 3]).is_err(),
                "Sequence A must refuse unencrypted playback"
            );
        }

        // Sequence B: entering sole-member waiting from Stage v0 must switch protocol to 1.
        {
            let mut dave = Dave::new(1, 9).unwrap().with_stage(true);
            dave.start_unencrypted();
            dave.session.set_external_sender(&server.external).unwrap();
            dave.enter_sole_member_waiting().unwrap();
            assert_eq!(dave.protocol(), 1, "Sequence B must switch protocol to 1");
            assert!(!dave.unencrypted(), "Sequence B must not remain unencrypted");
            assert!(!dave.media_ready(), "Sequence B must not send/play unencrypted media");
            assert!(!dave.media_secure(), "Sequence B must block video");
            assert!(dave.waiting);
            assert!(
                dave.encrypt(davey::MediaType::AUDIO, davey::Codec::OPUS, &[1, 2, 3])
                    .is_err()
            );
            assert!(dave.decrypt(2, davey::MediaType::AUDIO, &[1, 2, 3]).is_err());
        }

        // Sequence D: Op 21 (v1, id=5), then Op 30 (id=6), then Op 22 (id=5) with pending MLS [6].
        {
            let mut alice = Dave::new(1, 9).unwrap().with_stage(true);
            let mut bob = Dave::new(2, 9).unwrap().with_stage(true);
            alice.session.set_external_sender(&server.external).unwrap();
            bob.start_unencrypted();
            bob.session.set_external_sender(&server.external).unwrap();
            alice.connect(&[1, 2]).unwrap();
            bob.connect(&[1, 2]).unwrap();
            bob.ready = true;

            bob.prepare_protocol(5);
            let bob_pkg = bob.key_package().unwrap();
            let (_commit, welcome) = server.add(&mut alice, &bob_pkg);
            let id6 = 6u16.to_be_bytes();
            assert_eq!(
                bob.group_changed(30, &[&id6[..], &welcome].concat()),
                Ok(Some(6))
            );
            assert_eq!(bob.execute(5), Ok(true));
            assert_eq!(bob.protocol(), 1, "Sequence D must switch protocol to 1");
            assert!(!bob.unencrypted(), "Sequence D must not remain unencrypted");
            assert!(bob.transitioning(), "pending MLS transition 6 remains queued");
            assert!(!bob.media_secure(), "Sequence D must keep media_secure false until 6 executes");
            assert!(!bob.settled(), "Sequence D must keep recovery deadline armed");
            assert_eq!(
                bob.decrypt(1, davey::MediaType::AUDIO, &[1, 2, 3, 4]),
                Err(DecryptFailure::UnencryptedFrame),
                "Sequence D must reject unencrypted frames after protocol transition executes"
            );
            let encrypted = bob
                .encrypt(davey::MediaType::AUDIO, davey::Codec::OPUS, &[1, 2, 3, 4])
                .unwrap();
            assert_ne!(&*encrypted, &[1, 2, 3, 4], "Sequence D must never emit plaintext");
        }
    }

    #[test]
    fn media_secure_blocks_half_done_stage_upgrade_while_steady_v0_flows() {
        let server = TestDelivery::new();
        let mut alice = Dave::new(1, 9).unwrap().with_stage(true);
        let mut bob = Dave::new(2, 9).unwrap().with_stage(true);
        alice.session.set_external_sender(&server.external).unwrap();
        bob.start_unencrypted();
        bob.session.set_external_sender(&server.external).unwrap();
        assert!(bob.media_ready() && bob.media_secure(), "steady Stage v0 flows");

        // Op 24 (reinitialize) starts upgrade: voice audio keeps v0 passthrough (module 510098),
        // but media_secure must turn false so video stops queueing plaintext into VideoSender.
        bob.reinitialize().unwrap();
        assert!(bob.media_ready() && bob.unencrypted());
        assert!(
            !bob.media_secure(),
            "Op 24 half-done Stage upgrade must turn media_secure false"
        );

        // Op 21 (id != 0) from steady Stage v0 must also turn media_secure false immediately.
        bob.start_unencrypted();
        assert!(bob.media_secure());
        bob.prepare_protocol(5);
        assert!(
            !bob.media_secure(),
            "prepared protocol transition during Stage upgrade must turn media_secure false"
        );

        // Op 30 (id != 0) from steady Stage v0 must turn media_secure false until Op 22 executes.
        bob.start_unencrypted();
        bob.cancel_protocol(5);
        alice.connect(&[1, 2]).unwrap();
        bob.connect(&[1, 2]).unwrap();
        bob.ready = true;
        assert!(bob.media_secure());
        let bob_pkg = bob.key_package().unwrap();
        let (_commit, welcome) = server.add(&mut alice, &bob_pkg);
        let id7 = 7u16.to_be_bytes();
        assert_eq!(
            bob.group_changed(30, &[&id7[..], &welcome].concat()),
            Ok(Some(7))
        );
        assert!(
            !bob.media_secure(),
            "prepared MLS welcome during Stage upgrade must turn media_secure false"
        );
        assert_eq!(bob.execute(7), Ok(true));
        assert!(bob.media_secure() && bob.protocol() == 1);
    }

    #[test]
    fn reinitialize_preserves_prepared_protocol_transition_across_op24() {
        // Op 21 (v1, id=5) -> Op 24 (epoch 1, v1) -> Op 22 (5) must execute 5 and
        // switch to protocol 1, matching module 510098 prepareSecureFramesEpoch.
        let mut dave = Dave::new(1, 9).unwrap().with_stage(true);
        dave.start_unencrypted();
        dave.session
            .set_external_sender(&TestDelivery::new().external)
            .unwrap();
        dave.prepare_protocol(5);
        dave.reinitialize().unwrap();
        assert_eq!(
            dave.execute(5),
            Ok(true),
            "Op 24 reinitialize must not erase a prepared Op 21 protocol transition"
        );
        assert_eq!(dave.protocol(), 1);
        assert!(!dave.unencrypted());
        assert!(!dave.media_ready() && !dave.media_secure());
    }

    #[test]
    fn stage_v0_decrypt_handles_both_unencrypted_and_early_encrypted_frames_before_execute() {
        // Between Op 30 and Op 22 on a Stage upgrade, unencrypted audio keeps playing
        // (510098/695212), while a peer who executed Op 22 early has its encrypted frame decrypted
        // rather than fed raw as ciphertext into Opus/NetEq.
        let (mut bob, mut alice) = Dave::test_stage_upgrade_prepared_pair(9, 7);
        assert!(bob.unencrypted() && bob.session.is_ready());
        // Unencrypted packet from a peer not yet switched still passes through.
        let plain_in = [0x11, 0x22, 0x33, 0x44];
        assert_eq!(
            bob.decrypt(1, davey::MediaType::AUDIO, &plain_in),
            Ok(plain_in.to_vec())
        );
        // Peer executes early and sends DAVE-encrypted audio.
        let encrypted = alice
            .encrypt(davey::MediaType::AUDIO, davey::Codec::OPUS, &plain_in)
            .unwrap();
        assert_ne!(&*encrypted, &plain_in);
        assert_eq!(
            bob.decrypt(1, davey::MediaType::AUDIO, &encrypted),
            Ok(plain_in.to_vec()),
            "early encrypted packet must decrypt instead of passing raw ciphertext to Opus"
        );
        // Corrupted/wrong-key DAVE-framed ciphertext must fail rather than reach Opus.
        let mut tampered = encrypted.into_owned();
        tampered[0] ^= 0xff;
        assert_eq!(
            bob.decrypt(1, davey::MediaType::AUDIO, &tampered),
            Err(DecryptFailure::NoValidCryptor)
        );
    }

    #[test]
    fn lone_stage_v0_member_after_op24_enters_sole_member_waiting_instead_of_timing_out() {
        // A lone user in Stage v0 receiving Op 24 (epoch 1, v1) without Op 21 (id: 0)
        // must be able to enter sole-member waiting at v1 instead of dropping after 30 s.
        let mut dave = Dave::new(1, 9).unwrap().with_stage(true);
        dave.start_unencrypted();
        dave.session
            .set_external_sender(&TestDelivery::new().external)
            .unwrap();
        assert!(dave.alone());
        dave.reinitialize().unwrap();
        assert!(
            dave.should_wait_for_peer(),
            "lone Stage member after Op 24 must be eligible for sole-member waiting"
        );
        dave.enter_sole_member_waiting().unwrap();
        assert_eq!(dave.protocol(), 1);
        assert!(dave.waiting && !dave.unencrypted());
    }
}
