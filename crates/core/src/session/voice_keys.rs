//! The room has no long-lived key. Each device advertises an ephemeral HPKE
//! key, then sends its SFrame and caption keys only to eligible listeners.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use beamspeak_protocol::{self as pb, Body, Message};
use chacha20poly1305::aead::{Aead, Payload};
use chacha20poly1305::{KeyInit, XChaCha20Poly1305};
use zeroize::Zeroizing;

use super::{Audience, MediaKey, Output, Session, is_direct};
use crate::keys::{authentic, context, now, pair, random, unwrap, wrap};

mod shares;
#[cfg(test)]
mod tests;

pub(super) use shares::Shares;

type Secret = Zeroizing<[u8; 32]>;

struct Peer {
    hello: pb::VoiceKey,
    expires: u64,
    epoch: u64,
    sequence: u64,
    audio: Option<Secret>,
    captions: Option<Secret>,
    previous_captions: Option<Secret>,
}

#[derive(Default)]
pub(super) struct Room {
    exchange: Option<(Secret, [u8; 32])>,
    peers: BTreeMap<String, Peer>,
    epoch: u64,
    sequence: u64,
    captions: Option<Secret>,
    pending: VecDeque<String>,
    sending: BTreeSet<u64>,
    next_keys: BTreeMap<u64, Secret>,
    next_captions: Option<Secret>,
    activate_at: Option<u64>,
    changed: bool,
}

impl Room {
    pub(super) fn restart_distribution(&mut self) {
        self.pending.clear();
        self.next_keys.clear();
        self.next_captions = None;
        self.activate_at = None;
        self.changed = true;
    }
}

fn announcement(address: &str, key: &pb::VoiceKey) -> [u8; 32] {
    let mut data = key.clone();
    data.signature = Default::default();
    context(&[
        b"beamspeak-voice-v1",
        address.as_bytes(),
        &data.encode_to_vec(),
    ])
}

fn exchange(address: &str, share: &pb::VoiceShare, from: &[u8], to: &[u8]) -> [u8; 32] {
    let video = share.video_id.to_be_bytes();
    let purpose: &[&[u8]] = match share.video_id {
        0 => &[b"beamspeak-share-v1"],
        _ => &[b"beamspeak-video-v1", &video],
    };
    let details: &[&[u8]] = &[
        address.as_bytes(),
        share.scope.as_bytes(),
        share.participant_id.as_bytes(),
        share.to.as_bytes(),
        &share.epoch.to_be_bytes(),
        from,
        to,
    ];
    context(&[purpose, details].concat())
}

fn install(link: u64, sender: bool, voice_id: u32, secret: Option<&Secret>) -> Output {
    let key = secret.map_or_else(Vec::new, |it| it.to_vec());
    Output::Media {
        link,
        sender,
        voice_id,
        key: MediaKey(Zeroizing::new(key)),
    }
}

impl Session {
    pub(super) fn advertise_key(&mut self) {
        if self.voice_id == 0 || self.state.channel.is_empty() {
            return;
        }
        let pass = match &self.grant {
            Some(grant) => {
                let Some(proof) = grant.proof(&self.address) else {
                    return;
                };
                proof.to_vec()
            }
            None if self.pass.is_empty() => Vec::new(),
            None => return,
        };
        let (_, public) = self.room.exchange.get_or_insert_with(pair);
        let mut key = pb::VoiceKey {
            scope: self.state.channel.clone(),
            participant_id: self.state.id.clone(),
            voice_id: self.voice_id,
            key: public.to_vec().into(),
            device: self.identity.public_key().to_vec().into(),
            pass: pass.into(),
            signature: Default::default(),
        };
        key.signature = self
            .identity
            .signature(&announcement(&self.address, &key))
            .into();
        self.send(Body::VoiceKey(key));
    }

    fn eligible(&self, key: &pb::VoiceKey) -> Option<u64> {
        let member = self.state.members.get(&key.participant_id)?;
        if key.key.len() != 32
            || key.voice_id == 0
            || key.voice_id == self.voice_id
            || key.participant_id == self.state.id
            || key.pass.len() > 8192
            || self.room.peers.values().any(|it| {
                it.hello.voice_id == key.voice_id && it.hello.participant_id != key.participant_id
            })
        {
            return None;
        }
        authentic(
            &key.device,
            &announcement(&self.address, key),
            &key.signature,
        )?;
        if self.accounts.is_empty() && self.grant.is_none() && !is_direct(&key.scope) {
            return (key.device == member.user[..] && key.pass.is_empty()).then_some(u64::MAX);
        }
        let grant = self.grant.as_ref()?;
        let holder = grant.holder(&self.address, &key.device, &key.pass, now())?;
        if holder.user != member.user
            || (!member.handle.is_empty()
                && !holder.name.as_deref()?.eq_ignore_ascii_case(&member.handle))
        {
            return None;
        }
        if is_direct(&key.scope) {
            let direct = self.state.directs.get(&key.scope)?;
            let people = match direct.audience(&key.scope, &self.user, &self.state.handle)? {
                Audience::People(people) | Audience::Agents(people) => people,
            };
            if !people
                .get(&holder.user)?
                .eq_ignore_ascii_case(holder.name.as_deref()?)
            {
                return None;
            }
        }
        Some(
            holder
                .expires
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?
                .as_millis() as u64,
        )
    }

    pub(super) fn learn_key(&mut self, hello: pb::VoiceKey) {
        let Some(expires) = self.eligible(&hello) else {
            return;
        };
        let id = hello.participant_id.clone();
        if let Some(peer) = self.room.peers.get_mut(&id)
            && peer.hello.key == hello.key
            && peer.hello.device == hello.device
            && peer.hello.voice_id == hello.voice_id
        {
            peer.expires = peer.expires.max(expires);
            return;
        }
        self.forget_key(&id);
        self.room.changed |=
            self.state.captioning || (self.state.in_voice && self.state.members[&id].in_voice);
        let hello_id = id.clone();
        self.room.peers.insert(
            id,
            Peer {
                hello,
                expires,
                epoch: 0,
                sequence: 0,
                audio: None,
                captions: None,
                previous_captions: None,
            },
        );
        self.watcher_changed(&hello_id, false);
    }

    fn media_link(&self, id: &str) -> Option<u64> {
        let member = self.state.members.get(id)?;
        Some(self.state.relay.or(member.link)?.id)
    }

    fn suspend_sender(&mut self) {
        for link in &self.room.sending {
            self.outputs
                .push_back(install(*link, true, self.voice_id, None));
        }
        self.room.sending.clear();
        self.room.restart_distribution();
        self.room.captions = None;
    }

    pub(super) fn leave_audio(&mut self) {
        self.suspend_sender();
        for peer in self.room.peers.values_mut() {
            peer.audio = None;
        }
    }

    pub(super) fn voice_changed(&mut self, id: &str) {
        let link = self.media_link(id);
        if let Some(peer) = self.room.peers.get_mut(id) {
            let installed = peer.audio.take().is_some();
            if installed && let Some(link) = link {
                self.outputs
                    .push_back(install(link, false, peer.hello.voice_id, None));
            }
            let member = &self.state.members[id];
            if self.state.in_voice && (!member.in_voice || member.voice_id != peer.hello.voice_id) {
                self.suspend_sender();
            }
            self.room.changed |= self.state.in_voice;
        }
    }

    pub(super) fn forget_key(&mut self, id: &str) {
        if let Some(peer) = self.room.peers.remove(id) {
            self.watcher_changed(id, true);
            if let Some(link) = self.media_link(id) {
                self.outputs
                    .push_back(install(link, false, peer.hello.voice_id, None));
            }
            if self.state.captioning
                || (self.state.in_voice && self.state.members.get(id).is_some_and(|it| it.in_voice))
            {
                self.suspend_sender();
            }
        }
    }

    pub(super) fn clear_media(&mut self) {
        if self.voice_id != 0
            && let Some(link) = self.state.relay
        {
            self.outputs
                .push_back(install(link.id, true, self.voice_id, None));
            for peer in self.room.peers.values() {
                self.outputs
                    .push_back(install(link.id, false, peer.hello.voice_id, None));
            }
        }
        self.room = Room::default();
    }

    pub(super) fn link_opened(&mut self, only: Option<&str>) {
        self.room.restart_distribution();
        if only.is_none() {
            self.room.sending.clear();
        }
        for (id, peer) in &self.room.peers {
            if only.is_none_or(|name| name == id)
                && let Some(key) = &peer.audio
                && let Some(link) = self.media_link(id)
            {
                self.outputs
                    .push_back(install(link, false, peer.hello.voice_id, Some(key)));
            }
        }
    }

    /// Batch membership changes and leave room for ordinary signaling.
    pub(super) fn rotate_media(&mut self) {
        if self.ticks.is_multiple_of(20) && !self.room.peers.is_empty() {
            let time = now();
            let expired = self
                .room
                .peers
                .iter()
                .filter(|(_, it)| it.expires <= time)
                .map(|(id, _)| id.clone())
                .collect::<Vec<_>>();
            for id in expired {
                self.forget_key(&id);
            }
        }
        if let Some(at) = self.room.activate_at {
            if self.ticks < at {
                return;
            }
            self.activate();
        }
        if self.room.changed && self.room.pending.is_empty() {
            self.room.changed = false;
            self.room.epoch += 1;
            self.room.next_captions = if self.state.captioning {
                random().map(Zeroizing::new)
            } else {
                None
            };
            for id in self.room.peers.keys() {
                if self.state.captioning || (self.state.in_voice && self.state.members[id].in_voice)
                {
                    self.room.pending.push_back(id.clone());
                }
            }
            if self.room.pending.is_empty() {
                self.activate();
                return;
            }
        }
        if self.room.pending.is_empty() || self.room.exchange.is_none() {
            return;
        }
        // Existing listeners keep playing during a join. After a departure
        // the old key is revoked, so budget more work to resume sooner.
        let playing = !self.room.sending.is_empty();
        for _ in 0..if playing { 1 } else { 3 } {
            self.distribute();
            if self.room.pending.is_empty() {
                if playing {
                    self.room.activate_at = Some(self.ticks + 1);
                } else {
                    self.activate();
                }
                break;
            }
        }
    }

    fn activate(&mut self) {
        self.room.activate_at = None;
        self.room.captions = self.room.next_captions.take();
        for link in &self.room.sending {
            if !self.room.next_keys.contains_key(link) {
                self.outputs
                    .push_back(install(*link, true, self.voice_id, None));
            }
        }
        self.room.sending.clear();
        for (link, key) in std::mem::take(&mut self.room.next_keys) {
            self.outputs
                .push_back(install(link, true, self.voice_id, Some(&key)));
            self.room.sending.insert(link);
        }
    }

    fn distribute(&mut self) {
        if self.room.exchange.is_none() || self.room.pending.is_empty() {
            return;
        }
        let time = now();
        let mut shares = Vec::new();
        for _ in 0..pb::SHARE_BATCH {
            let Some(id) = self.room.pending.pop_front() else {
                break;
            };
            let Some(peer) = self.room.peers.get(&id) else {
                continue;
            };
            if peer.expires <= time {
                continue;
            }
            let member = &self.state.members[&id];
            let link = self.media_link(&id).filter(|_| {
                self.state.in_voice && member.in_voice && member.voice_id == peer.hello.voice_id
            });
            if link.is_none() && self.room.next_captions.is_none() {
                continue;
            }
            if let Some(link) = link
                && let std::collections::btree_map::Entry::Vacant(slot) =
                    self.room.next_keys.entry(link)
                && let Some(key) = random().map(Zeroizing::new)
            {
                slot.insert(key);
            }
            let key = link.and_then(|link| self.room.next_keys.get(&link));
            let bundle = pb::MediaSecrets {
                audio: key.map_or_else(Vec::new, |it| it.to_vec()).into(),
                captions: self
                    .room
                    .next_captions
                    .as_ref()
                    .map_or_else(Vec::new, |it| it.to_vec())
                    .into(),
                ..Default::default()
            };
            shares.extend(self.seal_share(&id, self.room.epoch, 0, &bundle));
        }
        self.send_shares(shares);
    }

    /// Encrypts these for someone, if they can be trusted with it.
    fn seal_share(
        &self,
        id: &str,
        epoch: u64,
        video_id: u32,
        secrets: &pb::MediaSecrets,
    ) -> Option<pb::VoiceShare> {
        let (_, public) = self.room.exchange.as_ref()?;
        let peer = self.room.peers.get(id)?;
        if peer.expires <= now() {
            return None;
        }
        let mut share = pb::VoiceShare {
            scope: self.state.channel.clone(),
            participant_id: self.state.id.clone(),
            to: id.into(),
            epoch,
            video_id,
            ..Default::default()
        };
        let info = exchange(&self.address, &share, public, &peer.hello.key);
        let data = Zeroizing::new(secrets.encode_to_vec());
        let sealed = wrap(&peer.hello.key, &info, &data)?;
        share.signature = self.identity.signature(&context(&[&info, &sealed])).into();
        share.sealed = sealed.into();
        Some(share)
    }

    fn send_shares(&mut self, mut shares: Vec<pb::VoiceShare>) {
        match shares.len() {
            0 => {}
            1 => self.send(Body::VoiceShare(shares.pop().unwrap())),
            _ => self.send(Body::VoiceShares(pb::VoiceShares { shares })),
        }
    }

    /// Decrypts what someone who can be trusted sent to the user.
    fn open_share(&self, share: &pb::VoiceShare) -> Option<pb::MediaSecrets> {
        let peer = self.room.peers.get(&share.participant_id)?;
        let (secret, public) = self.room.exchange.as_ref()?;
        if share.to != self.state.id || share.sealed.len() > 256 || peer.expires <= now() {
            return None;
        }
        let info = exchange(&self.address, share, &peer.hello.key, public);
        authentic(
            &peer.hello.device,
            &context(&[&info, &share.sealed]),
            &share.signature,
        )?;
        let plain = unwrap(&secret[..], &info, &share.sealed)?;
        pb::MediaSecrets::decode(plain.as_slice()).ok()
    }

    pub(super) fn receive_share(&mut self, share: pb::VoiceShare) {
        if share.video_id != 0 {
            return self.receive_video(share);
        }
        let id = &share.participant_id;
        let link = self.media_link(id);
        let latest = self.room.peers.get(id).map_or(0, |it| it.epoch);
        if share.epoch <= latest {
            return;
        }
        let Some(keys) = self.open_share(&share) else {
            return;
        };
        let Some(peer) = self.room.peers.get_mut(id) else {
            return;
        };
        let member = &self.state.members[id];
        peer.epoch = share.epoch;
        peer.previous_captions = peer.captions.take().filter(|_| !keys.captions.is_empty());
        peer.captions = keys.captions.as_ref().try_into().ok().map(Zeroizing::new);
        peer.audio =
            if self.state.in_voice && member.in_voice && member.voice_id == peer.hello.voice_id {
                keys.audio.as_ref().try_into().ok().map(Zeroizing::new)
            } else {
                None
            };
        if let Some(link) = link {
            self.outputs.push_back(install(
                link,
                false,
                peer.hello.voice_id,
                peer.audio.as_ref(),
            ));
        }
    }

    pub(super) fn encrypt_caption(&mut self, id: u64, text: &str) -> Option<pb::SealedCaption> {
        if text.len() > pb::MAX_TEXT_BYTES {
            return None;
        }
        let key = self.room.captions.as_ref()?;
        self.room.sequence += 1;
        let sequence = self.room.sequence;
        let nonce = random::<24>()?;
        let aad = caption_context(&self.state.channel, &self.state.id, id, sequence);
        let payload = Payload {
            msg: text.as_bytes(),
            aad: &aad,
        };
        let cipher = XChaCha20Poly1305::new((&**key).into());
        let data = cipher.encrypt((&nonce).into(), payload).ok()?;
        let ciphertext = [nonce.as_slice(), &data].concat();
        let signature = self.identity.signature(&context(&[&aad, &ciphertext]));
        Some(pb::SealedCaption {
            sequence,
            ciphertext: ciphertext.into(),
            signature: signature.into(),
        })
    }

    pub(super) fn decrypt_caption(&mut self, event: &pb::UtteranceEvent) -> Option<String> {
        let peer = self.room.peers.get_mut(&event.participant_id)?;
        let caption = event.caption.as_ref()?;
        if caption.sequence <= peer.sequence || peer.expires <= now() || !event.text.is_empty() {
            return None;
        }
        let key = peer.captions.as_ref()?;
        let aad = caption_context(
            &event.scope,
            &event.participant_id,
            event.utterance_id,
            caption.sequence,
        );
        authentic(
            &peer.hello.device,
            &context(&[&aad, &caption.ciphertext]),
            &caption.signature,
        )?;
        let (nonce, msg) = caption.ciphertext.split_first_chunk::<24>()?;
        let open = |key: &Secret| {
            XChaCha20Poly1305::new((&**key).into())
                .decrypt(nonce.into(), Payload { msg, aad: &aad })
                .ok()
        };
        let plain = if let Some(plain) = open(key) {
            peer.previous_captions = None;
            plain
        } else {
            open(peer.previous_captions.as_ref()?)?
        };
        peer.sequence = caption.sequence;
        String::from_utf8(plain).ok()
    }
}

fn caption_context(scope: &str, id: &str, utterance: u64, sequence: u64) -> [u8; 32] {
    context(&[
        b"beamspeak-caption-v1",
        scope.as_bytes(),
        id.as_bytes(),
        &utterance.to_be_bytes(),
        &sequence.to_be_bytes(),
    ])
}
