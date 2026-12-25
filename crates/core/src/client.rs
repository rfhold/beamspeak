//! A client's connections to several servers at once.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::time::Duration;

use beamspeak_protocol as pb;
use beamspeak_protocol::{Body, Envelope, Message};
use beamspeak_voice::proximity::{Gains, Hearing, Pose};

use crate::accounts::{Grant, PassProblem};
use crate::identity::Identity;
use crate::session::{Call, Output, Session, TICK};
use crate::state::{Member, State, Status};

/// A channel on some server.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Destination {
    pub url: String,
    pub channel: String,
}

/// Someone met on a visit.
#[derive(Debug, Clone, PartialEq)]
pub struct Guest {
    pub destination: Destination,
    /// Their participant id there.
    pub id: String,
    pub member: Member,
    /// Whether this is where to show and hear them. People can be met in
    /// several places at once, and this is where they are loudest.
    pub nearest: bool,
}

/// Everything the user is connected to.
///
/// There is one main channel. It is on the server that the socket leads to,
/// or on another one behind that server's gateway. Beyond that the user can
/// visit channels on other servers, always through the gateway, so that only
/// one server ever sees their IP address.
pub struct Client {
    identity: Identity,
    hearing: Option<Hearing>,
    pose: Option<Pose>,
    /// With the server that the socket leads to.
    host: Session,
    host_url: String,
    /// The main channel, unless that is on the host.
    behind: Option<Visit>,
    visits: Vec<Visit>,
    outputs: VecDeque<Output>,
    ticks: u64,
    last_tunnel: u32,
    /// Counts what the user has said. Also the id of the latest.
    utterances: u64,
    /// The utterance that is being transcribed.
    captioned: Option<u64>,
    alias: String,
    /// Whether the user is in a place that belongs to a server they visit.
    /// Then only people there learn what they say, not the main channel.
    secluded: bool,
    /// By the URL of the service they are from.
    passes: BTreeMap<String, Pass>,
}

/// How long to use a pass before getting the next. They last longer.
const RENEWAL: Duration = Duration::from_secs(5 * 60);
const RENEWAL_RETRY: Duration = Duration::from_secs(60);

#[derive(Default)]
struct Pass {
    grant: Option<Grant>,
    /// The tick at which to get another.
    due: u64,
    /// Whether that is happening.
    requested: bool,
}

/// A session with a server behind the gateway.
struct Visit {
    destination: Destination,
    session: Session,
    /// Which of the gateway's tunnels it uses. 0 if none.
    tunnel: u32,
    /// The tick at which to connect again.
    due: Option<u64>,
    volume: f32,
    /// Where people there stand, as far as this user is concerned.
    places: HashMap<String, [f32; 3]>,
}

impl Client {
    /// `behind` is the main channel's server if the socket leads to a gateway
    /// on the way there.
    pub fn new(identity: Identity, hearing: Option<Hearing>, behind: Option<String>) -> Self {
        let behind = behind.map(|url| {
            let channel = String::new();
            let destination = Destination { url, channel };
            Visit::new(destination, Session::new(identity.clone(), hearing))
        });
        Self {
            host: Session::new(identity.clone(), hearing),
            identity,
            hearing,
            pose: None,
            host_url: String::new(),
            behind,
            visits: Vec::new(),
            outputs: VecDeque::new(),
            ticks: 0,
            last_tunnel: 0,
            utterances: 0,
            captioned: None,
            alias: String::new(),
            secluded: false,
            passes: BTreeMap::new(),
        }
    }

    /// The next thing to do. Drain this after every other call.
    pub fn poll(&mut self) -> Option<Output> {
        self.outputs.pop_front()
    }

    /// The main channel.
    pub fn state(&self) -> &State {
        self.main().state()
    }

    /// Everyone met on visits. People in the main channel are left out, and so
    /// is the user.
    pub fn guests(&self) -> Vec<Guest> {
        let guests = self.met().into_iter();
        guests
            .filter(|met| !met.known)
            .map(|met| Guest {
                destination: met.visit.destination.clone(),
                id: met.id.clone(),
                member: met.member.clone(),
                nearest: met.chosen,
            })
            .collect()
    }

    /// What helps a link connect.
    pub fn ice_servers(&self, call: &Call) -> &[pb::IceServer] {
        match call {
            // Always within reach.
            Call::Relay { .. } => &[],
            Call::Offer | Call::Answer(_) => self.host.ice_servers(),
        }
    }

    /// Links to send the user's voice over.
    pub fn listeners(&self) -> Vec<u64> {
        let main = self.main().listeners().into_iter();
        let main = main.filter(|_| !self.secluded);
        let main = main.map(|link| number(self.main_tunnel(), link));
        let audible = self.visits.iter().filter(|visit| visit.volume > 0.0);
        let visits = audible.flat_map(|visit| {
            let links = visit.session.listeners().into_iter();
            links.map(|link| number(visit.tunnel, link))
        });
        main.chain(visits).collect()
    }

    /// How loud everyone's voice should play, by their number: see
    /// [`voice_number`].
    pub fn gains(&self) -> Vec<(u64, Gains)> {
        let tunnel = self.main_tunnel();
        let main = self.main().gains();
        let main = main.map(|(source, gains)| (number(tunnel, source), gains));
        let met = self.met().into_iter().filter_map(|met| {
            let source = met.visit.session.source(met.member)?;
            let gains = if met.chosen { met.gains } else { Gains::SILENT };
            Some((number(met.visit.tunnel, source), gains))
        });
        main.chain(met).collect()
    }

    /// How it goes with each server being visited, by URL. They let the user
    /// in once they are [`Status::Online`].
    pub fn access(&self) -> BTreeMap<String, Status> {
        let mut access = BTreeMap::new();
        for visit in &self.visits {
            let status = &visit.session.state().status;
            let known = access.entry(visit.destination.url.clone());
            let known = known.or_insert_with(|| status.clone());
            if *status == Status::Online {
                known.clone_from(status);
            }
        }
        access
    }

    /// Everyone on every visit.
    fn met(&self) -> Vec<Met<'_>> {
        // Of those in the main channel, whoever is secluded is heard only on
        // visits, but stands where the main channel says.
        let main = self.main().state().members.values();
        let secluded = main.filter(|member| member.volume == Some(0.0));
        let secluded: HashMap<_, _> = secluded
            .filter_map(|member| Some((member.user, member.pose.as_ref()?.position)))
            .collect();
        let main = self.main().state().members.values();
        let mut here: HashSet<_> = main.map(|member| member.user).collect();
        here.insert(self.main().user());
        here.extend(self.visits.iter().map(|visit| visit.session.user()));
        let mut met: Vec<Met> = Vec::new();
        let mut loudest: HashMap<[u8; 32], usize> = HashMap::new();
        for visit in &self.visits {
            for (id, member) in &visit.session.state().members {
                let place = secluded.get(&member.user).or(visit.places.get(id));
                let gains = self.gains_at(place) * member.volume.unwrap_or(1.0);
                let known = here.contains(&member.user);
                let mut chosen = !known || secluded.contains_key(&member.user);
                if chosen && let Some(&rival) = loudest.get(&member.user) {
                    let rival: &mut Met = &mut met[rival];
                    chosen = gains.left + gains.right > rival.gains.left + rival.gains.right;
                    rival.chosen = !chosen;
                }
                if chosen {
                    loudest.insert(member.user, met.len());
                }
                met.push(Met {
                    known,
                    visit,
                    id,
                    member,
                    gains,
                    chosen,
                });
            }
        }
        met
    }

    fn gains_at(&self, place: Option<&[f32; 3]>) -> Gains {
        match (&self.hearing, &self.pose, place) {
            (None, ..) => Gains::FULL,
            (Some(hearing), Some(own), Some(place)) => hearing.gains(own, *place),
            _ => Gains::SILENT,
        }
    }

    fn main(&self) -> &Session {
        self.behind.as_ref().map_or(&self.host, |it| &it.session)
    }

    fn main_mut(&mut self) -> &mut Session {
        match &mut self.behind {
            Some(visit) => &mut visit.session,
            None => &mut self.host,
        }
    }

    fn main_tunnel(&self) -> u32 {
        self.behind.as_ref().map_or(0, |visit| visit.tunnel)
    }
}

/// Someone on a visit, as this user hears them.
struct Met<'a> {
    visit: &'a Visit,
    id: &'a String,
    member: &'a Member,
    gains: Gains,
    /// Whether they are the user or in the main channel.
    known: bool,
    /// Whether this is where to hear and see them.
    chosen: bool,
}

/// What the user wants. Kept across reconnects.
impl Client {
    /// See [`Session::allow_direct_voice`]. Never applies behind a gateway,
    /// which would be pointless then.
    pub fn allow_direct_voice(&mut self, allowed: bool) {
        self.host.allow_direct_voice(allowed);
        self.settle();
    }

    pub fn join(&mut self, channel: &str) {
        self.main_mut().join(channel);
        self.settle();
    }

    pub fn say(&mut self, text: &str) {
        self.main_mut().say(text);
        self.settle();
    }

    /// Says something that nobody needs to keep to whoever can hear the user.
    pub fn utter(&mut self, text: &str) {
        self.utterances += 1;
        self.publish_utterance(self.utterances, text, false);
    }

    /// Turns transcribing what the user says on or off. This only records the
    /// wish; whoever has the microphone calls [`Self::caption`].
    pub fn set_captions(&mut self, on: bool) {
        self.main_mut().set_captions(on);
        self.captioned = None;
    }

    /// Shows people what the user is saying. Until it is `done`, each call
    /// replaces the text before.
    pub fn caption(&mut self, text: &str, done: bool) {
        if !self.state().captioning {
            return;
        }
        self.main_mut().set_caption_problem(None);
        let id = self.captioned.take().unwrap_or_else(|| {
            self.utterances += 1;
            self.utterances
        });
        self.captioned = (!done).then_some(id);
        // Anything typed since then is more recent.
        if id == self.utterances {
            self.publish_utterance(id, text, true);
        }
    }

    pub fn caption_failed(&mut self, why: &str) {
        if self.state().captioning {
            self.main_mut().set_caption_problem(Some(why));
        }
        self.captioned = None;
    }

    fn publish_utterance(&mut self, id: u64, text: &str, spoken: bool) {
        if self.secluded {
            self.main_mut().note(id, text, spoken);
        } else {
            self.main_mut().utter(id, text, spoken);
        }
        for visit in self.visits.iter_mut().filter(|visit| visit.volume > 0.0) {
            visit.session.utter(id, text, spoken);
        }
        self.settle();
    }

    pub fn set_voice(&mut self, in_voice: bool) {
        self.main_mut().set_voice(in_voice);
        self.settle();
    }

    pub fn set_muted(&mut self, muted: bool) {
        self.main_mut().set_muted(muted);
    }

    /// See [`Session::set_alias`]. It is the same everywhere.
    pub fn set_alias(&mut self, alias: &str) {
        self.alias = alias.into();
        self.main_mut().set_alias(alias);
        for visit in &mut self.visits {
            visit.session.set_alias(alias);
        }
        self.settle();
    }

    /// See [`Session::set_invite`]. It is for the main channel's server.
    pub fn set_invite(&mut self, code: String) {
        self.main_mut().set_invite(code);
    }

    /// See [`Session::create_invite`].
    pub fn create_invite(&mut self) {
        self.main_mut().create_invite();
        self.settle();
    }

    /// See [`Session::remove_member`].
    pub fn remove_member(&mut self, user: [u8; 32]) {
        self.main_mut().remove_member(user);
        self.settle();
    }

    /// See [`Session::cancel_invite`].
    pub fn cancel_invite(&mut self, code: &str) {
        self.main_mut().cancel_invite(code);
        self.settle();
    }

    /// See [`Session::watch_members`]. It is for the main channel's server.
    pub fn watch_members(&mut self, watch: bool) {
        self.main_mut().watch_members(watch);
        self.settle();
    }

    pub fn dismiss_invite(&mut self) {
        self.main_mut().dismiss_invite();
    }

    /// See [`Session::set_pass`]. It is for the main channel's server.
    pub fn set_pass(&mut self, pass: Vec<u8>) {
        self.main_mut().set_pass(pass);
        self.settle();
    }

    /// Cheap enough to call every frame.
    pub fn set_pose(&mut self, pose: Pose) {
        self.pose = Some(pose);
        self.main_mut().set_pose(pose);
    }

    /// Changes something that the main channel shares.
    pub fn set_object(&mut self, name: &str, value: Vec<u8>) {
        self.main_mut().set_object(name, value);
        self.settle();
    }

    /// Visits exactly these channels, being heard there at this volume from 0
    /// to 1. The voice follows the user in and out of voice.
    pub fn set_visits(&mut self, wanted: &BTreeMap<Destination, f32>) {
        for visit in &mut self.visits {
            if !wanted.contains_key(&visit.destination) {
                visit.hang_up("", &mut self.host, &mut self.outputs);
            }
        }
        self.visits
            .retain(|it| wanted.contains_key(&it.destination));
        for (destination, volume) in wanted {
            // Fewer steps mean fewer messages.
            let volume = (volume.clamp(0.0, 1.0) * 10.0).round() / 10.0;
            let known = self.visits.iter_mut();
            let mut known = known.filter(|visit| visit.destination == *destination);
            if let Some(visit) = known.next() {
                if visit.volume != volume {
                    visit.volume = volume;
                    visit.session.set_volume(volume);
                }
                continue;
            }
            let mut session = Session::new(self.identity.clone(), None);
            session.join(&destination.channel);
            session.set_volume(volume);
            session.set_alias(&self.alias);
            let mut visit = Visit::new(destination.clone(), session);
            visit.volume = volume;
            self.visits.push(visit);
        }
        self.settle();
    }

    /// Says whose place the user is in, by the server's URL, if anyone's. On
    /// other servers than the host, only people there hear them.
    pub fn enter(&mut self, url: Option<&str>) {
        let host = pb::address(&self.host_url);
        let secluded = url.is_some_and(|url| pb::address(url) != host);
        if self.secluded != secluded {
            self.secluded = secluded;
            let volume = if secluded { 0.0 } else { 1.0 };
            self.main_mut().set_volume(volume);
            self.settle();
        }
    }

    /// Decides where someone met on a visit stands. They are silent before.
    pub fn place_guest(&mut self, destination: &Destination, id: &str, place: [f32; 3]) {
        let mut visits = self.visits.iter_mut();
        if let Some(visit) = visits.find(|visit| visit.destination == *destination) {
            visit.places.insert(id.into(), place);
        }
    }
}

/// What happened. These mirror [`Session`].
impl Client {
    pub fn opened(&mut self, url: &str) {
        self.host_url = url.into();
        self.host.opened(url);
        self.settle();
    }

    /// Returns how long to wait before connecting again, if that is worth it.
    pub fn closed(&mut self, reason: &str) -> Option<Duration> {
        let delay = self.host.closed(reason);
        for visit in self.behind.iter_mut().chain(&mut self.visits) {
            visit.tunnel_closed(reason, &mut self.host, &mut self.outputs);
            visit.due = Some(0);
        }
        self.settle();
        delay
    }

    pub fn received(&mut self, message: &[u8]) {
        match Envelope::decode(message).ok().and_then(|it| it.body) {
            Some(Body::GatewayData(data)) => {
                if let Some(visit) = self.visit_by(data.tunnel) {
                    visit.session.received(&data.envelope);
                }
            }
            Some(Body::GatewayClose(close)) => {
                let now = self.ticks;
                let mut visits = self.behind.iter_mut().chain(&mut self.visits);
                if let Some(visit) = visits.find(|it| is(close.tunnel, it.tunnel)) {
                    let reason = &close.reason;
                    let delay = visit.tunnel_closed(reason, &mut self.host, &mut self.outputs);
                    visit.due = delay.map(|delay| now + ticks(delay));
                }
            }
            _ => self.host.received(message),
        }
        self.settle();
    }

    pub fn link_described(&mut self, link: u64, sdp: String) {
        self.on_link(link, |session, link| session.link_described(link, sdp));
    }

    pub fn link_connected(&mut self, link: u64) {
        self.on_link(link, Session::link_connected);
    }

    pub fn link_failed(&mut self, link: u64) {
        self.on_link(link, Session::link_failed);
    }

    /// Reports whether the user is talking, and whose voices are heard, by
    /// their numbers.
    pub fn set_speaking(&mut self, me: bool, voices: &BTreeSet<u64>) {
        let of = |tunnel: u32| -> BTreeSet<u64> {
            let voices = voices.iter().filter(|it| *it >> 32 == u64::from(tunnel));
            voices.map(|it| it & u64::from(u32::MAX)).collect()
        };
        let main = of(self.main_tunnel());
        self.main_mut().set_speaking(me, &main);
        for visit in &mut self.visits {
            visit.session.set_speaking(me, &of(visit.tunnel));
        }
        self.notice_secluded();
    }

    /// Shows in the main channel what people there say only on visits.
    fn notice_secluded(&mut self) {
        let main = match &mut self.behind {
            Some(visit) => &mut visit.session,
            None => &mut self.host,
        };
        for visit in &self.visits {
            main.take_over(&visit.session);
        }
    }

    pub fn set_audio(&mut self, description: String) {
        self.main_mut().set_audio(description);
    }

    /// Answers [`Output::GetPass`].
    pub fn got_pass(&mut self, accounts: &str, grant: Result<Grant, PassProblem>) {
        let wait = if grant.is_ok() {
            RENEWAL
        } else {
            RENEWAL_RETRY
        };
        let due = self.ticks + ticks(wait);
        for session in self.sessions() {
            session.got_pass(accounts, &grant);
        }
        let known = Pass {
            grant: grant.ok(),
            due,
            requested: false,
        };
        self.passes.insert(accounts.into(), known);
        self.settle();
    }

    fn sessions(&mut self) -> impl Iterator<Item = &mut Session> {
        let visits = self.behind.iter_mut().chain(&mut self.visits);
        std::iter::once(&mut self.host).chain(visits.map(|visit| &mut visit.session))
    }

    /// Sees to it that every server gets the passes it needs.
    fn follow_passes(&mut self) {
        let now = self.ticks;
        let sessions = self.sessions();
        let wanted: BTreeSet<(String, bool)> = sessions
            .filter_map(|session| match session.awaits_pass() {
                Some(accounts) => Some((accounts.into(), true)),
                None => Some((session.uses_accounts()?.into(), false)),
            })
            .collect();
        for (accounts, at_login) in wanted {
            let known = self.passes.entry(accounts.clone()).or_default();
            let fresh = known.grant.clone().filter(|_| now < known.due);
            if at_login && let Some(grant) = fresh {
                for session in self.sessions() {
                    if session.awaits_pass().is_some() {
                        session.got_pass(&accounts, &Ok(grant.clone()));
                    }
                }
            } else if !known.requested && (at_login || now >= known.due) {
                known.requested = true;
                self.outputs.push_back(Output::GetPass(accounts));
            }
        }
    }

    /// Handles everything that depends on time. Call once per [`TICK`].
    pub fn tick(&mut self) {
        self.ticks += 1;
        self.host.tick();
        for visit in self.behind.iter_mut().chain(&mut self.visits) {
            visit.session.tick();
        }
        self.settle();
    }

    fn on_link(&mut self, link: u64, action: impl FnOnce(&mut Session, u64)) {
        let (tunnel, link) = ((link >> 32) as u32, link & u64::from(u32::MAX));
        if tunnel == 0 {
            action(&mut self.host, link);
        } else if let Some(visit) = self.visit_by(tunnel) {
            action(&mut visit.session, link);
        }
        self.settle();
    }

    fn visit_by(&mut self, tunnel: u32) -> Option<&mut Visit> {
        let mut visits = self.behind.iter_mut().chain(&mut self.visits);
        visits.find(|visit| is(tunnel, visit.tunnel))
    }

    /// Deals with the consequences of any change.
    fn settle(&mut self) {
        let in_voice = self.state().in_voice;
        for visit in &mut self.visits {
            visit.session.set_voice(in_voice);
        }
        if self.host.state().is_online() {
            for visit in self.behind.iter_mut().chain(&mut self.visits) {
                if visit.due.is_some_and(|due| due <= self.ticks) {
                    self.last_tunnel += 1;
                    visit.open(self.last_tunnel, &self.host_url, &mut self.host);
                }
            }
        }
        self.follow_passes();
        self.notice_secluded();
        if let Some(visit) = &mut self.behind {
            visit.session.follow(&self.host.state().status);
            visit.flush(true, &mut self.host, &mut self.outputs);
        }
        for visit in &mut self.visits {
            visit.flush(false, &mut self.host, &mut self.outputs);
        }
        let quiet = self.behind.is_some();
        while let Some(output) = self.host.poll() {
            // There, the host is only a way through.
            if !(quiet && matches!(output, Output::Chat(_))) {
                self.outputs.push_back(output);
            }
        }
    }
}

impl Visit {
    fn new(destination: Destination, session: Session) -> Self {
        Self {
            destination,
            session,
            tunnel: 0,
            due: Some(0),
            volume: 1.0,
            places: HashMap::new(),
        }
    }

    fn open(&mut self, tunnel: u32, gateway: &str, host: &mut Session) {
        self.tunnel = tunnel;
        self.due = None;
        let url = self.destination.url.clone();
        host.send(Body::GatewayOpen(pb::GatewayOpen { tunnel, url }));
        // The gateway keeps this until it is connected.
        self.session.opened_through(&self.destination.url, gateway);
    }

    fn tunnel_closed(
        &mut self,
        reason: &str,
        host: &mut Session,
        outputs: &mut VecDeque<Output>,
    ) -> Option<Duration> {
        self.places.clear();
        let delay = self.session.closed(reason);
        // While the links still go by this tunnel's number.
        self.flush(false, host, outputs);
        self.tunnel = 0;
        delay
    }

    fn hang_up(&mut self, reason: &str, host: &mut Session, outputs: &mut VecDeque<Output>) {
        let tunnel = self.tunnel;
        self.tunnel_closed(reason, host, outputs);
        if tunnel != 0 && host.state().is_online() {
            let reason = String::new();
            host.send(Body::GatewayClose(pb::GatewayClose { tunnel, reason }));
        }
    }

    /// Hands on what the session wants done.
    fn flush(&mut self, is_main: bool, host: &mut Session, outputs: &mut VecDeque<Output>) {
        let tunnel = self.tunnel;
        while let Some(output) = self.session.poll() {
            let output = match output {
                Output::Send(envelope) => {
                    if tunnel != 0 && host.state().is_online() {
                        let envelope = envelope.into();
                        host.send(Body::GatewayData(pb::GatewayData { tunnel, envelope }));
                    }
                    continue;
                }
                Output::Open { link, call } => Output::Open {
                    link: number(tunnel, link),
                    call,
                },
                Output::Answer { link, sdp } => Output::Answer {
                    link: number(tunnel, link),
                    sdp,
                },
                Output::Close { link } => Output::Close {
                    link: number(tunnel, link),
                },
                // What people say on visits is in their `Member::remark`.
                Output::Chat(_) | Output::Object(_) if !is_main => continue,
                Output::Chat(_) | Output::Object(_) | Output::GetPass(_) => output,
            };
            outputs.push_back(output);
        }
    }
}

fn ticks(duration: Duration) -> u64 {
    duration.as_millis().div_ceil(TICK.as_millis()) as u64
}

fn is(tunnel: u32, open: u32) -> bool {
    tunnel != 0 && tunnel == open
}

/// Makes a session's own number for something unique among all sessions.
fn number(tunnel: u32, within: u64) -> u64 {
    u64::from(tunnel) << 32 | within
}

/// The number of a voice that came over `link` from a relay, which calls the
/// speaker `name`. Without a relay, voices go by the number of their link.
pub fn voice_number(link: u64, name: u32) -> u64 {
    number((link >> 32) as u32, name.into())
}

#[cfg(test)]
mod tests {
    use beamspeak_voice::proximity::Falloff;

    use super::*;
    use crate::session::Call;

    const HOST: &str = "ws://host.example:1";

    /// A host with a relay, and the servers behind it.
    struct World {
        client: Client,
        outputs: Vec<Output>,
        /// What was sent to each tunnel, and where that leads.
        tunnels: BTreeMap<u32, (String, Vec<Body>)>,
        host: Vec<Body>,
    }

    fn identity(seed: u8) -> Identity {
        Identity::from_seed([seed; 32])
    }

    fn ready() -> Body {
        Body::SessionReady(pb::SessionReady {
            participant_id: "m".into(),
            relayed_voices: 8,
            ..Default::default()
        })
    }

    fn destination(url: &str, channel: &str) -> Destination {
        Destination {
            url: url.into(),
            channel: channel.into(),
        }
    }

    impl World {
        fn new(client: Client) -> Self {
            Self {
                client,
                outputs: Vec::new(),
                tunnels: BTreeMap::new(),
                host: Vec::new(),
            }
        }

        fn online(hearing: Option<Hearing>, behind: Option<String>) -> Self {
            let mut world = Self::new(Client::new(identity(7), hearing, behind));
            world.client.join("tower");
            world.client.opened(HOST);
            world.host_sends(ready());
            world
        }

        fn host_sends(&mut self, body: Body) {
            let message = Envelope::new(0, body).encode_to_vec();
            self.client.received(&message);
            self.collect();
        }

        fn from(&mut self, tunnel: u32, body: Body) {
            let envelope = Envelope::new(0, body).encode_to_vec().into();
            self.host_sends(Body::GatewayData(pb::GatewayData { tunnel, envelope }));
        }

        /// Someone arrives at the other end of a tunnel and talks.
        fn arrives(&mut self, tunnel: u32, channel: &str, id: &str, seed: u8) {
            for body in arrival(channel, id, seed) {
                self.from(tunnel, body);
            }
        }

        fn collect(&mut self) {
            while let Some(output) = self.client.poll() {
                let Output::Send(message) = output else {
                    self.outputs.push(output);
                    continue;
                };
                match Envelope::decode(message.as_slice()).unwrap().body.unwrap() {
                    Body::GatewayOpen(open) => {
                        self.tunnels.insert(open.tunnel, (open.url, vec![]));
                    }
                    Body::GatewayData(data) => {
                        let body = Envelope::decode(data.envelope).unwrap().body.unwrap();
                        self.tunnels.get_mut(&data.tunnel).unwrap().1.push(body);
                    }
                    Body::GatewayClose(close) => drop(self.tunnels.remove(&close.tunnel)),
                    body => self.host.push(body),
                }
            }
        }

        fn visit(&mut self, wanted: &[(&str, &str, f32)]) {
            let wanted = wanted.iter();
            let wanted = wanted.map(|(url, channel, it)| (destination(url, channel), *it));
            self.client.set_visits(&wanted.collect());
            self.collect();
        }

        fn guests(&self) -> Vec<(String, String)> {
            let guests = self.client.guests().into_iter();
            let guests = guests.filter(|guest| guest.nearest);
            guests.map(|it| (it.destination.url, it.id)).collect()
        }
    }

    fn arrival(channel: &str, id: &str, seed: u8) -> [Body; 2] {
        [
            Body::PresenceEvent(pb::PresenceEvent {
                scope: channel.into(),
                participant_id: id.into(),
                present: true,
                user: identity(seed).public_key().to_vec().into(),
                ..Default::default()
            }),
            Body::VoiceEvent(pb::VoiceEvent {
                scope: channel.into(),
                participant_id: id.into(),
                stream_id: "voice".into(),
                active: true,
                voice_id: 5,
                volume: None,
            }),
        ]
    }

    #[test]
    fn visits_log_in_through_the_host_and_never_directly() {
        let mut world = World::online(None, None);
        world.client.set_voice(true);
        world.visit(&[("wss://a.example", "lobby", 1.0)]);
        assert_eq!(world.tunnels[&1].0, "wss://a.example");
        let challenge = vec![3; 32];
        let hello = pb::ServerHello {
            challenge: challenge.clone().into(),
            ..Default::default()
        };
        world.from(1, Body::ServerHello(hello));
        let sent = &world.tunnels[&1].1;
        let [Body::ClientHello(_), Body::AuthProof(proof)] = &sent[..] else {
            panic!("{sent:?}");
        };
        assert_eq!(proof.address, "a.example:443");
        // The other server can tell, whatever the host claims.
        assert_eq!(proof.gateway, "host.example:1");
        let expected = identity(7).sign("a.example:443", "host.example:1", &challenge);
        assert_eq!(proof.signature.as_ref(), expected);

        world.outputs.clear();
        world.from(1, ready());
        let [Output::Open { link, call }] = &world.outputs[..] else {
            panic!("{:?}", world.outputs);
        };
        assert_eq!((link >> 32, call), (1, &Call::Relay { voices: 8 }));
        assert_eq!(world.client.listeners().len(), 2);

        let link = *link;
        world.outputs.clear();
        world.visit(&[]);
        assert_eq!(world.outputs, [Output::Close { link }]);
        assert!(world.tunnels.is_empty());
    }

    #[test]
    fn everyone_is_heard_once_where_they_are_loudest() {
        let falloff = Falloff {
            near: 1.0,
            far: 10.0,
        };
        let mut world = World::online(Some(falloff.into()), None);
        world.client.set_pose(Pose::at([0.0; 3]));
        world.visit(&[("ws://a.example", "x", 1.0), ("ws://b.example", "x", 1.0)]);
        for tunnel in [1, 2] {
            world.from(tunnel, ready());
            world.arrives(tunnel, "x", "both", 1);
            world.arrives(tunnel, "x", "mate", 2);
            world.arrives(tunnel, "x", "me", 7);
        }
        world.arrives(2, "x", "only-b", 3);
        // Also in the main channel, where they are already heard.
        for body in arrival("tower", "mate", 2) {
            world.host_sends(body);
        }
        let place = |world: &mut World, server: &str, id: &str, x: f32| {
            let destination = destination(server, "x");
            world.client.place_guest(&destination, id, [x, 0.0, 0.0]);
        };
        for id in ["both", "mate", "me"] {
            place(&mut world, "ws://a.example", id, 5.0);
            place(&mut world, "ws://b.example", id, 2.0);
        }
        let b = |id: &str| ("ws://b.example".to_string(), id.to_string());
        assert_eq!(world.guests(), [b("both"), b("only-b")]);
        let audible = |world: &World| {
            let gains = world.client.gains().into_iter();
            gains.filter(|(_, gains)| *gains != Gains::SILENT).count()
        };
        // Nobody has said where the last one stands.
        assert_eq!(audible(&world), 1);
        place(&mut world, "ws://b.example", "only-b", 3.0);
        assert_eq!(audible(&world), 2);

        place(&mut world, "ws://a.example", "both", 1.0);
        assert_eq!(world.guests()[0].0, "ws://a.example");
        assert_eq!(audible(&world), 2);
    }

    #[test]
    fn visits_come_back_after_either_connection_is_lost() {
        let mut world = World::online(None, None);
        world.visit(&[("ws://a.example", "x", 1.0)]);
        world.from(1, ready());
        world.arrives(1, "x", "ann", 1);
        assert_eq!(world.guests().len(), 1);
        world.host_sends(Body::GatewayClose(pb::GatewayClose {
            tunnel: 1,
            reason: "lost".into(),
        }));
        assert_eq!(world.guests().len(), 0);
        for _ in 0..10 {
            world.client.tick();
        }
        world.collect();
        assert!(world.tunnels.contains_key(&2));

        assert!(world.client.closed("lost").is_some());
        world.client.opened(HOST);
        world.collect();
        assert!(!world.tunnels.contains_key(&3));
        world.host_sends(ready());
        assert!(world.tunnels.contains_key(&3));
        // Late news from earlier tunnels is ignored.
        world.arrives(1, "x", "ann", 1);
        assert_eq!(world.guests().len(), 0);
    }

    #[test]
    fn the_main_channel_can_be_behind_the_host() {
        let mut world = World::online(None, Some("wss://a.example".into()));
        assert!(
            world
                .host
                .iter()
                .all(|it| !matches!(it, Body::Subscribe(_)))
        );
        assert_eq!(world.client.state().status, Status::Connecting);
        world.from(1, ready());
        assert!(world.client.state().is_online());
        world.client.set_voice(true);
        world.client.say("hi");
        world.collect();
        world.arrives(1, "tower", "ann", 1);
        let said = |body: &Body| matches!(body, Body::TextPublish(_));
        assert!(world.tunnels[&1].1.iter().any(said));
        assert_eq!(
            world.client.gains(),
            [(voice_number(1 << 32, 5), Gains::FULL)]
        );

        world.host_sends(Body::Error(pb::Error::default()));
        assert!(world.client.closed("lost").is_some());
        assert!(!world.client.state().is_online());
        world.client.opened(HOST);
        world.host_sends(Body::Error(pb::Error {
            code: "untrusted_key".into(),
            message: "unknown key".into(),
        }));
        assert!(world.client.closed("closed").is_none());
        let refused = Status::Refused("unknown key".into());
        assert_eq!(world.client.state().status, refused);
    }

    #[test]
    fn utterances_go_wherever_the_voice_does() {
        let mut world = World::online(None, None);
        world.visit(&[("ws://a.example", "x", 0.4), ("ws://b.example", "x", 0.0)]);
        for tunnel in [1, 2] {
            world.from(tunnel, ready());
        }
        world.client.utter("hello");
        world.collect();
        let count = |sent: &[Body]| {
            let sent = sent.iter();
            sent.filter(|it| matches!(it, Body::UtterancePublish(_)))
                .count()
        };
        assert_eq!(count(&world.host), 1);
        assert_eq!(count(&world.tunnels[&1].1), 1);
        assert_eq!(count(&world.tunnels[&2].1), 0);
    }

    #[test]
    fn only_people_there_learn_what_is_said_on_another_server() {
        let hearing = Falloff {
            near: 1.0,
            far: 10.0,
        };
        let mut world = World::online(Some(hearing.into()), None);
        world.client.set_pose(Pose::at([0.0; 3]));
        world.visit(&[("ws://a.example", "x", 1.0)]);
        world.from(1, ready());
        let url = "ws://a.example";
        assert_eq!(world.client.access()[url], Status::Online);
        world.client.set_voice(true);
        world.collect();
        let heard_by = |world: &World| world.client.listeners().len();
        let everywhere = heard_by(&world);
        let before = world.host.len();

        world.client.enter(Some(HOST));
        assert_eq!(heard_by(&world), everywhere);
        world.client.enter(Some(url));
        assert_eq!(heard_by(&world), everywhere - 1);
        world.client.utter("secret");
        world.collect();
        let tells = |body: &Body| matches!(body, Body::UtterancePublish(_));
        assert!(!world.host[before..].iter().any(tells));
        assert!(world.tunnels[&1].1.iter().any(tells));
        assert_eq!(world.client.state().remark.as_ref().unwrap().text, "secret");

        world.client.enter(None);
        assert_eq!(heard_by(&world), everywhere);
        world.client.utter("hello");
        world.collect();
        assert!(world.host[before..].iter().any(tells));
    }

    #[test]
    fn a_server_that_refuses_a_visit_gives_no_access() {
        let mut world = World::online(None, None);
        world.visit(&[("ws://a.example", "x", 1.0)]);
        assert_eq!(world.client.access()["ws://a.example"], Status::Connecting);
        world.from(
            1,
            Body::Error(pb::Error {
                code: "invite_required".into(),
                message: "you need an invite".into(),
            }),
        );
        world.host_sends(Body::GatewayClose(pb::GatewayClose {
            tunnel: 1,
            reason: "closed".into(),
        }));
        let refused = Status::Refused("you need an invite".into());
        assert_eq!(world.client.access()["ws://a.example"], refused);
    }

    #[test]
    fn captions_grow_until_done_or_overtaken() {
        let mut world = World::online(None, None);
        let sent = |world: &mut World, act: &dyn Fn(&mut Client)| {
            let before = world.host.len();
            act(&mut world.client);
            world.collect();
            let sent = world.host[before..].iter().filter_map(|body| match body {
                Body::UtterancePublish(it) => Some((it.utterance_id, it.text.clone(), it.spoken)),
                _ => None,
            });
            sent.collect::<Vec<_>>()
        };
        assert_eq!(sent(&mut world, &|it| it.caption("off", true)), []);
        world.client.set_captions(true);
        let good = sent(&mut world, &|it| {
            it.caption("good", false);
            it.caption("good morning", true);
            it.caption("all", false);
        });
        let spoken = |id, text: &str| (id, text.to_string(), true);
        assert_eq!(
            good,
            [
                spoken(1, "good"),
                spoken(1, "good morning"),
                spoken(2, "all")
            ]
        );
        let typed = sent(&mut world, &|it| {
            it.utter("typed");
            it.caption("all of you", true);
            it.caption("next", false);
        });
        assert_eq!(typed, [(3, "typed".into(), false), spoken(4, "next")]);

        world.client.caption_failed("no model");
        assert_eq!(
            world.client.state().caption_problem.as_deref(),
            Some("no model")
        );
        world.client.caption("again", true);
        assert_eq!(world.client.state().caption_problem, None);
    }

    #[test]
    fn passes_are_fetched_shared_and_renewed() {
        const ACCOUNTS: &str = "https://id.example";
        let hello = |client: &mut Client| {
            client.opened(HOST);
            let hello = pb::ServerHello {
                accounts: ACCOUNTS.into(),
                ..Default::default()
            };
            client.received(&Envelope::new(0, Body::ServerHello(hello)).encode_to_vec());
        };
        let drain = |client: &mut Client| -> (usize, Vec<Body>) {
            let mut requests = 0;
            let mut sent = Vec::new();
            while let Some(output) = client.poll() {
                match output {
                    Output::GetPass(url) => {
                        assert_eq!(url, ACCOUNTS);
                        requests += 1;
                    }
                    Output::Send(bytes) => {
                        sent.extend(Envelope::decode(&bytes[..]).unwrap().body);
                    }
                    _ => {}
                }
            }
            (requests, sent)
        };
        let pass = |server: &str| {
            let pass = pb::Pass {
                servers: vec![server.into()],
                ..Default::default()
            };
            let pass = pass.encode_to_vec().into();
            let signed = pb::SignedPass {
                pass,
                ..Default::default()
            };
            Grant {
                pass: signed.encode_to_vec(),
                name: "Ann".into(),
            }
        };

        let mut client = Client::new(identity(1), None, None);
        hello(&mut client);
        assert_eq!(drain(&mut client).0, 1);
        client.tick();
        assert_eq!(drain(&mut client).0, 0, "one request at a time");
        client.got_pass(ACCOUNTS, Err(PassProblem::SignedOut));
        assert_eq!(client.state().status, Status::SignIn(ACCOUNTS.into()));
        assert_eq!(client.closed("closed"), None);

        // A server cannot collect passes for others.
        hello(&mut client);
        assert_eq!(drain(&mut client).0, 1);
        client.got_pass(ACCOUNTS, Ok(pass("other.example:443")));
        assert!(drain(&mut client).1.is_empty());
        assert!(matches!(client.state().status, Status::Refused(_)));
        assert_eq!(client.state().alias, "");

        let mut client = Client::new(identity(1), None, None);
        hello(&mut client);
        drain(&mut client);
        client.got_pass(ACCOUNTS, Ok(pass("host.example:1")));
        let (_, sent) = drain(&mut client);
        assert!(matches!(&sent[..], [Body::AuthProof(proof)] if !proof.pass.is_empty()));
        client.received(&Envelope::new(0, ready()).encode_to_vec());
        let introduced = |sent: &[Body], name: &str| {
            let is_it = |body: &Body| matches!(body, Body::Profile(it) if it.alias == name);
            sent.iter().any(is_it)
        };
        // The account's name serves whoever chose none.
        assert!(introduced(&drain(&mut client).1, "Ann"));
        client.set_alias("Bee");
        assert!(introduced(&drain(&mut client).1, "Bee"));
        client.set_alias("");
        assert!(introduced(&drain(&mut client).1, "Ann"));
        client.set_alias("Bee");
        drain(&mut client);
        for _ in 0..ticks(RENEWAL) {
            assert_eq!(drain(&mut client).0, 0);
            client.tick();
        }
        assert_eq!(drain(&mut client).0, 1);
        client.got_pass(ACCOUNTS, Ok(pass("host.example:1")));
        assert!(matches!(&drain(&mut client).1[..], [Body::PassRenewal(_)]));
        assert_eq!(client.state().alias, "Bee");

        // The pass is still good after losing the connection.
        client.closed("lost");
        hello(&mut client);
        let (requests, sent) = drain(&mut client);
        assert_eq!(requests, 0);
        assert!(sent.iter().any(|body| matches!(body, Body::AuthProof(_))));
    }
}
