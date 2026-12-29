//! Screens, windows and cameras that people in voice show each other.

use std::collections::BTreeMap;
use std::mem::take;

use beamspeak_protocol as pb;
use beamspeak_protocol::{Body, ShareKind, ShareSize};
use beamspeak_relay::{PLACES, PlayerId, Size};

use super::{Hub, Member, Scope, distance};
use crate::connection::{Refusal, refuse};

/// In one scope.
const MAX_SHARES: usize = 4;

/// Something that a member shows.
#[derive(Clone)]
pub(super) struct Share {
    id: String,
    kind: ShareKind,
    sound: bool,
    /// The relay's number for it.
    video_id: PlayerId,
    /// Which of the sharer's tracks carry it.
    place: usize,
    /// The relay's number for each, by participant id.
    watchers: BTreeMap<String, PlayerId>,
}

impl Share {
    fn event(&self, scope: &str, member: &str, active: bool) -> Body {
        Body::ShareEvent(pb::ShareEvent {
            scope: scope.into(),
            participant_id: member.into(),
            share_id: self.id.clone(),
            active,
            kind: self.kind.into(),
            sound: self.sound,
            video_id: self.video_id,
        })
    }

    fn watchers(&self) -> Body {
        Body::ShareWatchers(pb::ShareWatchers {
            video_id: self.video_id,
            participant_ids: self.watchers.keys().cloned().collect(),
        })
    }
}

/// Whether they are both in voice, and near each other if they have positions.
fn can_hear(a: &Member, b: &Member, range: f32) -> bool {
    let is_near = match (a.position(), b.position()) {
        (Some(a), Some(b)) => distance(a, b) <= range,
        (None, None) => true,
        _ => false,
    };
    is_near && a.stream_id.is_some() && b.stream_id.is_some()
}

impl Member {
    pub(super) fn shares(&self, scope: &str) -> impl Iterator<Item = Body> {
        let shares = self.shares.iter();
        shares.map(move |it| it.event(scope, &self.id, true))
    }

    pub(super) fn has_watcher(&self, video_id: PlayerId, id: &str) -> bool {
        let mut shares = self.shares.iter();
        shares.any(|it| it.video_id == video_id && it.watchers.contains_key(id))
    }
}

impl Scope {
    /// Ends what someone shares, other than what they may keep.
    pub(super) fn end_shares(&mut self, name: &str, id: &str, may_stay: impl Fn(&Share) -> bool) {
        let Some(member) = self.members.get_mut(id) else {
            return;
        };
        let (kept, ended) = take(&mut member.shares).into_iter().partition(may_stay);
        member.shares = kept;
        let ended: Vec<Share> = ended;
        for share in ended {
            if let Some(video) = &self.video {
                video.stop(share.video_id);
            }
            self.tell_all(share.event(name, id, false));
        }
    }

    /// Ends shares of people who left voice, and has nobody watch whom they
    /// cannot hear. To be called whenever that may have changed.
    pub(super) fn settle_shares(&mut self, name: &str, range: f32) {
        let sharing = self.members.values().filter(|it| !it.shares.is_empty());
        let sharing: Vec<_> = sharing.map(|it| it.id.clone()).collect();
        for id in sharing {
            if self.members[&id].stream_id.is_none() {
                self.end_shares(name, &id, |_| false);
                continue;
            }
            let sharer = &self.members[&id];
            let is_out = |id: &String| {
                let watcher = self.members.get(id);
                !watcher.is_some_and(|it| can_hear(sharer, it, range))
            };
            let watches = sharer.shares.iter().flat_map(|share| {
                let watchers = share.watchers.keys();
                watchers.map(|it| (share.video_id, it.clone()))
            });
            let gone: Vec<_> = watches.filter(|(_, it)| is_out(it)).collect();
            for (video_id, watcher) in gone {
                self.watch(&id, &watcher, video_id, ShareSize::Unspecified);
                if let Some(watcher) = self.members.get(&watcher) {
                    let ended = pb::ShareWatch {
                        video_id,
                        size: ShareSize::Unspecified.into(),
                    };
                    watcher.outbox.send(0, Body::ShareWatch(ended));
                }
            }
        }
    }

    fn watch(&mut self, sharer: &str, watcher: &str, video_id: PlayerId, size: ShareSize) {
        let number = self.members.get(watcher).map(|it| it.voice_id);
        let Some(sharer) = self.members.get_mut(sharer) else {
            return;
        };
        let mut shares = sharer.shares.iter_mut();
        let Some(share) = shares.find(|it| it.video_id == video_id) else {
            return;
        };
        let size = match size {
            ShareSize::Unspecified => None,
            ShareSize::Small => Some(Size::Small),
            ShareSize::Full => Some(Size::Full),
        };
        // They may have left, and then only this knows their number.
        let known = share.watchers.get(watcher).copied();
        let Some(number) = known.or(number) else {
            return;
        };
        if let Some(video) = &self.video {
            video.watch(number, video_id, size);
        }
        let has_changed = known.is_some() != size.is_some();
        match size {
            Some(_) => drop(share.watchers.insert(watcher.into(), number)),
            None => drop(share.watchers.remove(watcher)),
        }
        if has_changed {
            sharer.outbox.send(0, share.watchers());
        }
    }
}

impl Hub {
    pub(super) fn settle_shares(&mut self, name: &str) {
        if let Some(scope) = self.scopes.get_mut(name) {
            scope.settle_shares(name, self.range);
        }
    }

    /// Lets others watch something. `video_id` is for that, if it is new.
    pub fn share(
        &mut self,
        id: &str,
        share: pb::SharePublish,
        video_id: PlayerId,
    ) -> Result<(), Refusal> {
        let Ok(kind @ (ShareKind::Screen | ShareKind::Window | ShareKind::Camera)) =
            ShareKind::try_from(share.kind)
        else {
            return refuse("invalid_share", "say what you share");
        };
        let name = &share.scope;
        let member = self.member(name, id)?;
        if member.stream_id.is_none() {
            return refuse("not_in_voice", "join voice there first");
        }
        if member.shares.iter().any(|it| it.id == share.share_id) {
            return Ok(());
        }
        let place = share.place as usize;
        if place >= PLACES || member.shares.iter().any(|it| it.place == place) {
            let message = format!("you can share {PLACES} things at once, each in its own place");
            return refuse("invalid_place", message);
        }
        let number = member.voice_id;
        let Some(scope) = self.scopes.get_mut(name) else {
            return Ok(());
        };
        let count: usize = scope.members.values().map(|it| it.shares.len()).sum();
        if count >= MAX_SHARES {
            let message = format!("only {MAX_SHARES} things can be shared here at once");
            return refuse("too_many_shares", message);
        }
        let share = Share {
            id: share.share_id,
            kind,
            sound: share.sound,
            video_id,
            place,
            watchers: BTreeMap::new(),
        };
        if let Some(video) = &scope.video {
            video.share(number, place, video_id);
        }
        scope.tell_all(share.event(name, id, true));
        if let Some(member) = scope.members.get_mut(id) {
            member.shares.push(share);
        }
        Ok(())
    }

    pub fn stop_share(&mut self, name: &str, id: &str, share_id: &str) {
        if let Some(scope) = self.scopes.get_mut(name) {
            scope.end_shares(name, id, |it| it.id != share_id);
        }
    }

    /// Ends the shares of everyone who may not share any more.
    pub fn check_shares(&mut self, may_share: impl Fn(&[u8; 32]) -> bool) {
        for (name, scope) in &mut self.scopes {
            let members = scope.members.values();
            let ended = members.filter(|it| !it.shares.is_empty() && !may_share(&it.user));
            let ended: Vec<_> = ended.map(|it| it.id.clone()).collect();
            for id in ended {
                scope.end_shares(name, &id, |_| false);
            }
        }
    }

    pub fn watch(&mut self, name: &str, id: &str, watch: pb::ShareWatch) -> Result<(), Refusal> {
        let Ok(size) = ShareSize::try_from(watch.size) else {
            return refuse("invalid_share", "there is no such size");
        };
        self.member(name, id)?;
        let range = self.range;
        let Some(scope) = self.scopes.get_mut(name) else {
            return Ok(());
        };
        let has = |it: &&Member| it.shares.iter().any(|it| it.video_id == watch.video_id);
        let sharer = scope.members.values().find(has);
        let near = |it: &&Member| it.id != id && can_hear(it, &scope.members[id], range);
        match sharer.filter(near).map(|it| it.id.clone()) {
            Some(sharer) => scope.watch(&sharer, id, watch.video_id, size),
            // It may just have ended.
            None if size == ShareSize::Unspecified => {}
            None => return refuse("unknown_share", "that is not shared near you any more"),
        }
        Ok(())
    }
}
