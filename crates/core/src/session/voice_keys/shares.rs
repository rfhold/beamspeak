//! Screens, windows and cameras that people in voice show each other. Each has
//! a secret of its own that only its watchers get, and a new one whenever they
//! change. All of it goes over a second connection to the relay.

use super::*;
use crate::session::{Call, LINK_RETRY, LINK_TIMEOUT};
use crate::state::{LinkPhase, Share, ShareKind, ShareSize};

/// As many as the second connection has places for.
pub(crate) const PLACES: usize = 2;

/// What the user shares.
struct Own {
    id: String,
    place: usize,
    /// The request that announced it, unless that was with a connection that
    /// is gone.
    announced: Option<u64>,
    epoch: u64,
    /// The secret in use. Without one, nothing is sent.
    key: Option<Secret>,
    next: Option<Secret>,
    /// Who has yet to get the next one.
    pending: VecDeque<String>,
    activate_at: Option<u64>,
    changed: bool,
}

impl Own {
    /// Makes sure that nobody goes on watching with the secret they have.
    fn revoke(&mut self) {
        self.key = None;
        self.next = None;
        self.pending.clear();
        self.activate_at = None;
        self.changed = true;
    }
}

#[derive(Default)]
pub(in crate::session) struct Shares {
    own: Vec<Own>,
    /// The latest epoch and secret of what others share.
    others: BTreeMap<u32, (u64, Option<Secret>)>,
    /// Requests to watch something, which the server may refuse.
    asked: BTreeMap<u64, u32>,
}

impl Shares {
    /// Whether that request was about sharing or watching.
    pub(in crate::session) fn are_asked(&self, request: u64) -> bool {
        self.asked.contains_key(&request) || self.own.iter().any(|it| it.announced == Some(request))
    }
}

fn write_kind(kind: ShareKind) -> i32 {
    let kind = match kind {
        ShareKind::Screen => pb::ShareKind::Screen,
        ShareKind::Window => pb::ShareKind::Window,
        ShareKind::Camera => pb::ShareKind::Camera,
    };
    kind.into()
}

fn read_kind(kind: i32) -> Option<ShareKind> {
    match pb::ShareKind::try_from(kind).ok()? {
        pb::ShareKind::Screen => Some(ShareKind::Screen),
        pb::ShareKind::Window => Some(ShareKind::Window),
        pb::ShareKind::Camera => Some(ShareKind::Camera),
        pb::ShareKind::Unspecified => None,
    }
}

impl Session {
    /// Shows something to whoever wants to watch, and returns the place for it
    /// in the second connection. It is in [`crate::State::shares`] until it
    /// ends, for whatever reason.
    pub(crate) fn share(&mut self, kind: ShareKind, sound: bool) -> Option<usize> {
        if !self.state.in_voice || !self.state.is_online() {
            self.tell("Join voice to share something.");
            return None;
        }
        if !self.state.can_share {
            self.tell("You cannot share anything on this server.");
            return None;
        }
        let is_free = |place: &usize| self.shares.own.iter().all(|it| it.place != *place);
        let Some(place) = (0..PLACES).find(is_free) else {
            self.tell("You can share two things at once.");
            return None;
        };
        let id = self.next_id().to_string();
        self.shares.own.push(Own {
            id,
            place,
            announced: None,
            epoch: 0,
            key: None,
            next: None,
            pending: VecDeque::new(),
            activate_at: None,
            changed: false,
        });
        self.state.shares.push(Share {
            number: 0,
            sharer: self.state.id.clone(),
            place: Some(place),
            kind,
            sound,
            watching: None,
            watchers: Vec::new(),
        });
        self.announce_shares();
        self.follow_shares();
        Some(place)
    }

    pub(crate) fn stop_share(&mut self, place: usize) {
        let own = self.shares.own.iter().find(|it| it.place == place);
        let Some(share_id) = own.map(|it| it.id.clone()) else {
            return;
        };
        self.end_own(&share_id);
        if self.state.is_online() {
            self.send(Body::ShareStop(pb::ShareStop { share_id }));
        }
    }

    /// Watches what someone shares, or no longer does.
    pub(crate) fn watch(&mut self, number: u32, size: Option<ShareSize>) {
        if size.is_some() && !self.state.in_voice {
            return self.tell("Join voice to watch.");
        }
        let mut shares = self.state.shares.iter_mut();
        let Some(share) = shares.find(|it| it.number == number && it.place.is_none()) else {
            return;
        };
        if share.watching == size {
            return;
        }
        share.watching = size;
        if size.is_none() {
            self.forget_picture(number);
        }
        self.ask_for(number, size);
        self.follow_shares();
    }

    fn ask_for(&mut self, number: u32, size: Option<ShareSize>) {
        let size = match size {
            None => pb::ShareSize::Unspecified,
            Some(ShareSize::Small) => pb::ShareSize::Small,
            Some(ShareSize::Full) => pb::ShareSize::Full,
        };
        self.send(Body::ShareWatch(pb::ShareWatch {
            video_id: number,
            size: size.into(),
        }));
        self.shares.asked.insert(self.last_id, number);
    }

    /// Tells the server what it does not know of yet.
    pub(in crate::session) fn announce_shares(&mut self) {
        for index in 0..self.shares.own.len() {
            let own = &self.shares.own[index];
            let mut shares = self.state.shares.iter();
            let Some(share) = shares.find(|it| it.place == Some(own.place)) else {
                continue;
            };
            if own.announced.is_some() {
                continue;
            }
            let publish = pb::SharePublish {
                scope: self.state.channel.clone(),
                share_id: own.id.clone(),
                kind: write_kind(share.kind),
                sound: share.sound,
                place: own.place as u32,
            };
            self.send(Body::SharePublish(publish));
            self.shares.own[index].announced = Some(self.last_id);
        }
    }

    /// See [`Shares::are_asked`].
    pub(in crate::session) fn share_answered(&mut self, request: u64, error: Option<&pb::Error>) {
        let watched = self.shares.asked.remove(&request);
        let Some(error) = error else {
            return;
        };
        if let Some(number) = watched {
            if !self.stop_watching(number) {
                return;
            }
            // The server may still believe in what was asked for before.
            self.ask_for(number, None);
        } else {
            let mut own = self.shares.own.iter();
            let own = own.find(|it| it.announced == Some(request));
            if let Some(id) = own.map(|it| it.id.clone()) {
                self.end_own(&id);
            }
        }
        self.tell(&error.message);
    }

    pub(in crate::session) fn share_event(&mut self, event: pb::ShareEvent) {
        let is_mine = event.participant_id == self.state.id;
        if is_mine {
            let own = self.shares.own.iter().find(|it| it.id == event.share_id);
            let Some(place) = own.map(|it| it.place) else {
                return;
            };
            if !event.active {
                return self.end_own(&event.share_id);
            }
            let mut shares = self.state.shares.iter_mut();
            if let Some(share) = shares.find(|it| it.place == Some(place))
                && event.video_id != 0
            {
                share.number = event.video_id;
            }
            return;
        }
        if !event.active {
            return self.end_shares(|it| it.number == event.video_id);
        }
        let is_known = self
            .state
            .shares
            .iter()
            .any(|it| it.number == event.video_id);
        if let Some(kind) = read_kind(event.kind)
            && event.video_id != 0
            && !is_known
            && self.state.members.contains_key(&event.participant_id)
        {
            self.state.shares.push(Share {
                number: event.video_id,
                sharer: event.participant_id,
                place: None,
                kind,
                sound: event.sound,
                watching: None,
                watchers: Vec::new(),
            });
        }
    }

    /// The server lets the user no longer watch something.
    pub(in crate::session) fn share_unwatched(&mut self, watch: &pb::ShareWatch) {
        if watch.size() == pb::ShareSize::Unspecified {
            self.stop_watching(watch.video_id);
        }
    }

    /// Whether the user watched it until now.
    fn stop_watching(&mut self, number: u32) -> bool {
        let mut shares = self.state.shares.iter_mut();
        let share = shares.find(|it| it.number == number && it.place.is_none());
        let was_watched = share.is_some_and(|it| it.watching.take().is_some());
        if was_watched {
            self.forget_picture(number);
            self.follow_shares();
        }
        was_watched
    }

    pub(in crate::session) fn share_watchers(&mut self, news: pb::ShareWatchers) {
        let mut shares = self.state.shares.iter_mut();
        let Some(share) = shares.find(|it| it.number == news.video_id && it.number != 0) else {
            return;
        };
        let Some(place) = share.place else {
            return;
        };
        let before = std::mem::replace(&mut share.watchers, news.participant_ids);
        let has_lost = before.iter().any(|it| !share.watchers.contains(it));
        let has_new = share.watchers.iter().any(|it| !before.contains(it));
        self.watchers_changed(place, has_lost, has_new);
    }

    fn watchers_changed(&mut self, place: usize, has_lost: bool, has_new: bool) {
        let mut own = self.shares.own.iter_mut();
        let Some(own) = own.find(|it| it.place == place) else {
            return;
        };
        own.changed |= has_new;
        if has_lost {
            own.revoke();
            self.install_own(place);
        }
    }

    /// Someone has another key, or none any more.
    pub(super) fn watcher_changed(&mut self, id: &str, is_lost: bool) {
        let shares = self.state.shares.iter();
        let watched = shares.filter(|it| it.watchers.iter().any(|it| it == id));
        let places: Vec<_> = watched.filter_map(|it| it.place).collect();
        for place in places {
            self.watchers_changed(place, is_lost, !is_lost);
        }
    }

    fn end_own(&mut self, id: &str) {
        let Some(index) = self.shares.own.iter().position(|it| it.id == id) else {
            return;
        };
        self.shares.own[index].revoke();
        let place = self.shares.own[index].place;
        self.install_own(place);
        self.shares.own.remove(index);
        self.state.shares.retain(|it| it.place != Some(place));
        self.follow_shares();
    }

    /// Forgets these shares of others.
    pub(in crate::session) fn end_shares(&mut self, is_over: impl Fn(&Share) -> bool) {
        let shares = std::mem::take(&mut self.state.shares).into_iter();
        let (over, kept) = shares.partition(|it| it.place.is_none() && is_over(it));
        self.state.shares = kept;
        let over: Vec<Share> = over;
        for share in over {
            if share.watching.is_some() {
                self.forget_picture(share.number);
            }
        }
        self.follow_shares();
    }

    /// The user has left voice.
    pub(in crate::session) fn leave_shares(&mut self) {
        while let Some(own) = self.shares.own.first() {
            let id = own.id.clone();
            self.end_own(&id);
        }
        for index in 0..self.state.shares.len() {
            if self.state.shares[index].watching.take().is_some() {
                self.forget_picture(self.state.shares[index].number);
            }
        }
        self.shares.asked.clear();
        self.follow_shares();
    }

    /// Nobody is there any more. What the user shares goes on once they are
    /// back in the same channel.
    pub(in crate::session) fn clear_shares(&mut self) {
        for own in &mut self.shares.own {
            own.revoke();
            own.announced = None;
            own.epoch = 0;
        }
        for place in 0..PLACES {
            self.install_own(place);
        }
        for share in &mut self.state.shares {
            if share.place.is_some() {
                share.number = 0;
                share.watchers.clear();
            }
        }
        self.end_shares(|_| true);
        self.shares.others.clear();
        self.shares.asked.clear();
        // The relay has to know the next connection by another number.
        self.close_video();
    }

    /// Keeps the second connection only for as long as it is of use.
    pub(in crate::session) fn follow_shares(&mut self) {
        let is_used =
            !self.shares.own.is_empty() || self.state.shares.iter().any(|it| it.watching.is_some());
        let is_wanted = is_used && self.state.in_voice && self.state.is_online();
        match (is_wanted, self.state.video) {
            (true, None) => self.open_video(),
            (false, Some(_)) => self.close_video(),
            _ => {}
        }
    }

    fn open_video(&mut self) {
        self.close_video();
        let link = self.new_link();
        self.state.video = Some(link);
        self.outputs.push_back(Output::Open {
            link: link.id,
            call: Call::Shares,
        });
        // The next connection counts from the start, so no secret of the user's
        // may be used in both.
        for own in &mut self.shares.own {
            own.revoke();
        }
        let watched = self.shares.others.iter();
        for (number, (_, secret)) in watched.filter(|(_, it)| it.1.is_some()) {
            self.outputs
                .push_back(picture(link.id, None, *number, secret.as_ref()));
        }
    }

    fn close_video(&mut self) {
        if let Some(link) = self.state.video.take()
            && link.phase != LinkPhase::Failed
        {
            self.outputs.push_back(Output::Close { link: link.id });
        }
    }

    /// Puts the secret in use, or the lack of one, into effect.
    fn install_own(&mut self, place: usize) {
        let number = self
            .state
            .shares
            .iter()
            .find(|it| it.place == Some(place))
            .map(|it| it.number);
        let own = self.shares.own.iter().find(|it| it.place == place);
        if let (Some(link), Some(number), Some(own)) = (self.state.video, number, own)
            && number != 0
        {
            self.outputs
                .push_back(picture(link.id, Some(place), number, own.key.as_ref()));
        }
    }

    fn forget_picture(&mut self, number: u32) {
        // Its epoch stays known, so that nobody can bring old secrets back.
        if let Some((_, secret)) = self.shares.others.get_mut(&number) {
            *secret = None;
        }
        if let Some(link) = self.state.video {
            self.outputs.push_back(picture(link.id, None, number, None));
        }
    }

    /// To be called once per tick.
    pub(in crate::session) fn tick_shares(&mut self) {
        if let Some(link) = self.state.video {
            match link.phase {
                LinkPhase::Connecting if self.age(&link) >= LINK_TIMEOUT => {
                    self.link_failed(link.id);
                }
                LinkPhase::Failed if self.age(&link) >= LINK_RETRY => self.open_video(),
                _ => {}
            }
        }
        for index in 0..self.shares.own.len() {
            self.rotate_share(index);
        }
    }

    fn rotate_share(&mut self, index: usize) {
        let ticks = self.ticks;
        let own = &mut self.shares.own[index];
        let place = own.place;
        if let Some(at) = own.activate_at {
            if ticks < at {
                return;
            }
            own.activate_at = None;
            own.key = own.next.take();
            self.install_own(place);
        }
        let mut shares = self.state.shares.iter();
        let Some(share) = shares.find(|it| it.place == Some(place)) else {
            return;
        };
        let own = &mut self.shares.own[index];
        if own.changed && own.pending.is_empty() && share.number != 0 {
            own.changed = false;
            own.epoch += 1;
            own.pending = share.watchers.iter().cloned().collect();
            own.next = random().map(Zeroizing::new);
        }
        if own.pending.is_empty() {
            return;
        }
        let count = own.pending.len().min(pb::SHARE_BATCH);
        let batch: Vec<_> = own.pending.drain(..count).collect();
        let (is_last, epoch) = (own.pending.is_empty(), own.epoch);
        // Whoever watches already goes on with the old one until then.
        own.activate_at = is_last.then_some(ticks + 1);
        let number = share.number;
        let secret = own.next.clone();
        if let Some(secret) = secret {
            let bundle = pb::MediaSecrets {
                video: secret.to_vec().into(),
                ..Default::default()
            };
            let sealed = batch.iter();
            let sealed = sealed.filter_map(|id| self.seal_share(id, epoch, number, &bundle));
            let sealed = sealed.collect();
            self.send_shares(sealed);
        }
    }

    pub(super) fn receive_video(&mut self, share: pb::VoiceShare) {
        let number = share.video_id;
        let mut shares = self.state.shares.iter();
        let is_watched = shares.any(|it| {
            it.number == number && it.sharer == share.participant_id && it.watching.is_some()
        });
        let latest = self.shares.others.get(&number).map_or(0, |it| it.0);
        if !is_watched || share.epoch <= latest {
            return;
        }
        let Some(secrets) = self.open_share(&share) else {
            return;
        };
        let secret = secrets.video.as_ref().try_into().ok().map(Zeroizing::new);
        if let Some(link) = self.state.video {
            self.outputs
                .push_back(picture(link.id, None, number, secret.as_ref()));
        }
        self.shares.others.insert(number, (share.epoch, secret));
    }
}

fn picture(link: u64, place: Option<usize>, number: u32, secret: Option<&Secret>) -> Output {
    let key = secret.map_or_else(Vec::new, |it| it.to_vec());
    Output::Video {
        link,
        place,
        number,
        key: MediaKey(Zeroizing::new(key)),
    }
}
