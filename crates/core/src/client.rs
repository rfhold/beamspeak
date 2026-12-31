//! A client's connections to several servers at once.

mod news;

pub use news::Alert;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::time::Duration;

use beamspeak_protocol as pb;
use beamspeak_protocol::{Body, Envelope, Message};
use beamspeak_voice::proximity::{Gains, Hearing, Pose};

use crate::accounts::{Grant, PassProblem};
use crate::contacts::Book;
use crate::files::{Attachment, NewFile, StoredFile};
use crate::identity::Identity;
use crate::invite::parse_server;
use crate::session::{Call, Erase, Output, Past, Session, TICK};
use crate::state::{Inviting, Limit, Member, Rules, ShareKind, ShareSize, State, Status};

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
/// The socket leads to one server, the host. The user can open others as well,
/// always through the host's gateway, so that only the host ever sees their IP
/// address. They look at one server at a time, and may be in voice on another.
///
/// Apart from that they can visit channels on other servers, in a world that
/// has several around them.
pub struct Client {
    pub(crate) identity: Identity,
    hearing: Option<Hearing>,
    pose: Option<Pose>,
    /// With the server that the socket leads to.
    host: Session,
    host_url: String,
    /// Other servers that the user has opened.
    behind: Vec<Visit>,
    /// The URL of the server that the user looks at.
    pub(crate) shown: String,
    visits: Vec<Visit>,
    /// Private conversations: the one that the user looks at, and the one where
    /// they are in voice. Each is a connection of its own, so that neither
    /// disturbs the channel they are in.
    pub(crate) phones: Vec<Visit>,
    /// The one that the user looks at.
    phone: Option<Destination>,
    /// What the user has seen of conversations that are closed.
    pasts: HashMap<Destination, Past>,
    pub(crate) outputs: VecDeque<Output>,
    pub(crate) ticks: u64,
    login_started: Option<u64>,
    cancel_redial: bool,
    last_tunnel: u32,
    /// Counts what the user has said. Also the id of the latest.
    utterances: u64,
    /// The utterance that is being transcribed.
    captioned: Option<u64>,
    /// Delayed microphone frames and transcripts must stay on their original routes.
    capture: u64,
    routes: Vec<(u32, String, String)>,
    alias: String,
    /// Whether the user is in a place that belongs to a server they visit.
    /// Then only people there learn what they say, not the main channel.
    secluded: bool,
    /// Whom the user has blocked where no server can remember that.
    blocked: BTreeMap<[u8; 32], String>,
    /// By the URL of the service they are from.
    pub(crate) passes: BTreeMap<String, Pass>,
    /// Contacts by the URL of the service.
    pub(crate) books: BTreeMap<String, Book>,
    /// What the account services were asked about them.
    pub(crate) questions: HashMap<[u8; 32], crate::contacts::Question>,
    /// Counts them.
    pub(crate) asked: u64,
    /// Whether the user looks at the window.
    attentive: bool,
    /// The tags of the alerts that they may still see.
    alerted: BTreeSet<String>,
}

/// How long to use a pass before getting the next. They last longer.
const RENEWAL: Duration = Duration::from_secs(5 * 60);
const RENEWAL_RETRY: Duration = Duration::from_secs(4);
const LOGIN_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Default)]
pub(crate) struct Pass {
    pub(crate) grant: Option<Grant>,
    /// The tick at which to get another.
    due: u64,
    /// Wall time also covers a wake before the first timer callback.
    renew_at_ms: u64,
    requested_ms: Option<u64>,
}

/// A session with a server behind the gateway.
pub(crate) struct Visit {
    pub(crate) destination: Destination,
    pub(crate) session: Session,
    /// Which of the gateway's tunnels it uses. 0 if none.
    tunnel: u32,
    /// The tick at which to connect again.
    due: Option<u64>,
    volume: f32,
    /// Where people there stand, as far as this user is concerned.
    places: HashMap<String, [f32; 3]>,
}

impl Client {
    /// `url` is where the socket will lead.
    pub fn new(identity: Identity, url: &str, hearing: Option<Hearing>) -> Self {
        let mut host = Session::new(identity.clone(), hearing);
        host.set_server(url);
        Self {
            host,
            identity,
            hearing,
            pose: None,
            host_url: url.into(),
            behind: Vec::new(),
            shown: url.into(),
            visits: Vec::new(),
            phones: Vec::new(),
            phone: None,
            pasts: HashMap::new(),
            outputs: VecDeque::new(),
            ticks: 0,
            login_started: None,
            cancel_redial: false,
            last_tunnel: 0,
            utterances: 0,
            captioned: None,
            capture: 0,
            routes: Vec::new(),
            alias: String::new(),
            secluded: false,
            blocked: BTreeMap::new(),
            passes: BTreeMap::new(),
            books: BTreeMap::new(),
            questions: HashMap::new(),
            asked: 0,
            attentive: true,
            alerted: BTreeSet::new(),
        }
    }

    /// The next thing to do. Drain this after every other call.
    pub fn poll(&mut self) -> Option<Output> {
        self.outputs.pop_front()
    }

    /// The server that the user looks at.
    pub fn state(&self) -> &State {
        self.main().state()
    }

    /// The server where the user is in voice. While they are not, the one that
    /// they look at.
    pub fn voice(&self) -> &State {
        match self.call() {
            Some(call) if self.hearing.is_none() => call,
            _ => self.at(self.talking()).state(),
        }
    }

    /// The private conversation or quiet channel beside the main view.
    pub fn phone(&self) -> Option<&State> {
        let wanted = self.phone.as_ref()?;
        let mut phones = self.phones.iter();
        let phone = phones.find(|it| it.destination == *wanted);
        phone.map(|it| it.session.state())
    }

    /// Whether the user is in voice anywhere, and so needs sound.
    pub fn is_talking(&self) -> bool {
        self.voice().in_voice || self.call().is_some()
    }

    /// The private conversation where the user is in voice, if any.
    pub fn call(&self) -> Option<&State> {
        let mut states = self.phones.iter().map(|it| it.session.state());
        states.find(|it| it.in_voice)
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
            Call::Relay { .. } | Call::Shares => &[],
            Call::Offer | Call::Answer(_) => self.host.ice_servers(),
        }
    }

    fn voice_routes(&self) -> impl Iterator<Item = (u32, &Session)> {
        let main = (!self.secluded).then(|| (self.voice_tunnel(), self.at(self.talking())));
        let visits = self.visits.iter().filter(|visit| visit.volume > 0.0);
        let others = visits
            .chain(&self.phones)
            .map(|it| (it.tunnel, &it.session));
        main.into_iter().chain(others).filter(|(_, session)| {
            let state = session.state();
            state.in_voice && state.is_online()
        })
    }

    /// Links to send the user's voice over.
    pub fn listeners(&self) -> Vec<u64> {
        self.voice_routes()
            .flat_map(|(tunnel, session)| {
                session
                    .listeners()
                    .into_iter()
                    .map(move |link| number(tunnel, link))
            })
            .collect()
    }

    /// Tag audio and captions with this value and discard them if it changes.
    pub fn capture_id(&self) -> u64 {
        self.capture
    }

    fn follow_routes(&mut self) {
        let previous = self
            .routes
            .iter()
            .map(|(tunnel, id, channel)| (*tunnel, id, channel));
        let routes = self.voice_routes().map(|(tunnel, session)| {
            let state = session.state();
            (tunnel, &state.id, &state.channel)
        });
        if !routes.eq(previous) {
            self.routes = self
                .voice_routes()
                .map(|(tunnel, session)| {
                    let state = session.state();
                    (tunnel, state.id.clone(), state.channel.clone())
                })
                .collect();
            self.capture += 1;
            self.captioned = None;
        }
    }

    /// How loud everyone's voice should play, by their number: see
    /// [`voice_number`].
    pub fn gains(&self) -> Vec<(u64, Gains)> {
        let tunnel = self.voice_tunnel();
        let main = self.at(self.talking()).gains();
        let main = main.map(|(source, gains)| (number(tunnel, source), gains));
        let met = self.met().into_iter().filter_map(|met| {
            let source = met.visit.session.source(met.member)?;
            let gains = if met.chosen { met.gains } else { Gains::SILENT };
            Some((number(met.visit.tunnel, source), gains))
        });
        let phones = self.phones.iter().flat_map(|phone| {
            let gains = phone.session.gains();
            gains.map(|(source, gains)| (number(phone.tunnel, source), gains))
        });
        main.chain(met).chain(phones).collect()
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
            .filter_map(|member| Some((who(member), member.pose.as_ref()?.position)))
            .collect();
        let main = self.main().state().members.values();
        let mut here: HashSet<_> = main.map(who).collect();
        here.insert((self.main().user(), None));
        here.extend(self.visits.iter().map(|it| (it.session.user(), None)));
        let mut met: Vec<Met> = Vec::new();
        let mut loudest: HashMap<Who, usize> = HashMap::new();
        for visit in &self.visits {
            for (id, member) in &visit.session.state().members {
                let who = who(member);
                let place = secluded.get(&who).or(visit.places.get(id));
                let gains = match member.blocked {
                    true => Gains::SILENT,
                    false => self.gains_at(place) * member.volume.unwrap_or(1.0),
                };
                let known = here.contains(&who);
                let mut chosen = !known || secluded.contains_key(&who);
                if chosen && let Some(&rival) = loudest.get(&who) {
                    let rival: &mut Met = &mut met[rival];
                    chosen = gains.left + gains.right > rival.gains.left + rival.gains.right;
                    rival.chosen = !chosen;
                }
                if chosen {
                    loudest.insert(who, met.len());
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

    pub(crate) fn main(&self) -> &Session {
        self.at(self.place(&self.shown))
    }

    pub(crate) fn main_mut(&mut self) -> &mut Session {
        self.at_mut(self.place(&self.shown))
    }

    /// Where in `behind` this server is. `None` for the host.
    pub(crate) fn place(&self, url: &str) -> Option<usize> {
        let mut behind = self.behind.iter();
        behind.position(|visit| visit.destination.url == url)
    }

    /// As [`Self::place`], for the server where the user is in voice.
    fn talking(&self) -> Option<usize> {
        if self.host.state().in_voice {
            return None;
        }
        let mut behind = self.behind.iter();
        let place = behind.position(|visit| visit.session.state().in_voice);
        place.or_else(|| self.place(&self.shown))
    }

    fn at(&self, place: Option<usize>) -> &Session {
        place.map_or(&self.host, |index| &self.behind[index].session)
    }

    pub(crate) fn at_mut(&mut self, place: Option<usize>) -> &mut Session {
        match place {
            Some(index) => &mut self.behind[index].session,
            None => &mut self.host,
        }
    }

    /// Every server that the user has open.
    pub(crate) fn open(&mut self) -> impl Iterator<Item = &mut Session> {
        let behind = self.behind.iter_mut().map(|visit| &mut visit.session);
        std::iter::once(&mut self.host).chain(behind)
    }

    fn voice_tunnel(&self) -> u32 {
        self.talking().map_or(0, |index| self.behind[index].tunnel)
    }
}

/// A person, or an agent of theirs by its name.
type Who = ([u8; 32], Option<String>);

/// Who that is on every server, whatever their id there.
fn who(member: &Member) -> Who {
    let agent = member.handle.split_once('/');
    (member.user, agent.map(|(_, name)| name.to_lowercase()))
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
    /// Looks at the server at `url`, opening it if necessary, in this channel to
    /// begin with. Tries again if it had turned the user away.
    pub fn show(&mut self, url: &str, channel: &str) {
        self.cancel_direct_requests();
        self.phone = None;
        self.shown = url.into();
        match self.place(url) {
            Some(index) => {
                let visit = &mut self.behind[index];
                if let Status::Refused(_) = visit.session.state().status {
                    visit.reopen(&mut self.host, &mut self.outputs);
                }
            }
            None if url != self.host_url => {
                let mut session = Session::new(self.identity.clone(), self.hearing);
                session.set_server(url);
                session.join(channel);
                session.set_alias(&self.alias);
                session.set_muted(self.host.state().muted);
                session.set_captions(self.host.state().captioning);
                let destination = Destination {
                    url: url.into(),
                    channel: String::new(),
                };
                self.behind.push(Visit::new(destination, session));
            }
            None => {}
        }
        self.settle();
    }

    /// Closes every server that is not among these, apart from the host.
    pub fn keep_open(&mut self, urls: &[String]) {
        for visit in &mut self.behind {
            if !urls.contains(&visit.destination.url) {
                visit.hang_up("", &mut self.host, &mut self.outputs);
            }
        }
        self.behind
            .retain(|visit| urls.contains(&visit.destination.url));
        for phone in &mut self.phones {
            let url = &phone.destination.url;
            if !urls.contains(url) && *url != self.host_url {
                phone.session.set_voice(false);
                self.phone.take_if(|it| it.url == *url);
            }
        }
        if self.place(&self.shown).is_none() {
            self.shown.clone_from(&self.host_url);
        }
        self.settle();
    }

    /// Enters the server that the user looks at with an invite, given as a link
    /// or only its code.
    pub fn use_invite(&mut self, invite: &str) {
        let (url, code) = match parse_server(invite) {
            (url, Some(code)) => (Some(url), code),
            (_, None) => (None, invite.trim().into()),
        };
        let is_online = self.state().is_online();
        if url.is_some_and(|url| pb::address(&url) != pb::address(&self.shown)) {
            let why = "that invite is for another server";
            match is_online {
                true => self.main_mut().notice(why),
                false => self.main_mut().refuse(why),
            }
        } else if is_online && code.starts_with(pb::CHANNEL_CODE) {
            self.main_mut().look_invite(&code);
        } else {
            self.main_mut().set_invite(code);
            self.reopen();
        }
        self.settle();
    }

    /// Only previews channel invites on the connected home server. Never reconnects.
    pub fn preview_home_channel_invite(&mut self, invite: &str) {
        let (url, code) = parse_server(invite);
        let local = code.is_none() || url == self.host_url.trim_end_matches('/');
        let code = code.as_deref().unwrap_or_else(|| invite.trim());
        if self.shown == self.host_url
            && self.state().is_online()
            && local
            && code
                .strip_prefix(pb::CHANNEL_CODE)
                .is_some_and(|it| !it.is_empty() && it.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            self.host.look_invite(code);
        } else {
            self.main_mut()
                .tell("Enter a channel invitation for your connected home server.");
        }
        self.settle();
    }

    /// Connects again to the server that the user looks at.
    fn reopen(&mut self) {
        match self.place(&self.shown) {
            Some(index) => self.behind[index].reopen(&mut self.host, &mut self.outputs),
            None => self.outputs.push_back(Output::Reconnect),
        }
    }

    /// Enters the channel in [`State::preview`].
    pub fn accept_invite(&mut self) {
        if self.main_mut().accept_invite() {
            self.reopen();
        }
        self.settle();
    }

    /// Accepts an online preview without joining or changing voice.
    pub fn accept_invite_in_place(&mut self) {
        self.main_mut().accept_invite_in_place();
        self.settle();
    }

    pub fn decline_invite(&mut self) {
        self.main_mut().decline_invite();
    }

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

    /// Looks at the private conversation with this scope.
    pub fn show_direct(&mut self, scope: &str) {
        if !crate::is_direct(scope) && !scope.starts_with("inbox/") {
            return;
        }
        self.show_phone(scope);
    }

    /// Reads an ordinary channel without moving voice or leaving the tower.
    /// Use `phone()` for its state and `close_direct()` to put it away.
    pub fn show_channel(&mut self, scope: &str) {
        if scope.trim().is_empty()
            || scope.len() > 128
            || scope.contains(char::is_control)
            || crate::is_direct(scope)
            || scope.starts_with("inbox/")
        {
            return;
        }
        self.show_phone(scope);
    }

    fn show_phone(&mut self, scope: &str) {
        self.cancel_direct_requests();
        let destination = Destination {
            url: self.shown.clone(),
            channel: scope.into(),
        };
        self.phone = Some(destination.clone());
        if !self.phones.iter().any(|it| it.destination == destination) {
            // Everyone in a call is right at the ear.
            let mut session = Session::new(self.identity.clone(), None);
            session.set_server(&destination.url);
            session.know_direct(scope, self.state().directs.get(scope));
            session.set_contacts(&self.state().contacts.clone());
            if let Some(past) = self.pasts.remove(&destination) {
                session.resume(scope, past);
            }
            session.join(scope);
            session.set_alias(&self.alias);
            session.set_muted(self.host.state().muted);
            session.set_captions(self.host.state().captioning);
            self.phones.push(Visit::new(destination, session));
        }
        self.settle();
    }

    /// Stops looking at a conversation or quiet channel. A call goes on.
    pub fn close_direct(&mut self) {
        self.cancel_direct_requests();
        self.phone = None;
        self.settle();
    }

    fn phone_mut(&mut self) -> Option<&mut Session> {
        let wanted = self.phone.as_ref()?;
        let mut phones = self.phones.iter_mut();
        let phone = phones.find(|it| it.destination == *wanted);
        phone.map(|it| &mut it.session)
    }

    /// As [`Self::say`], in the private conversation.
    pub fn say_direct(&mut self, text: &str) {
        if let Some(phone) = self.phone_mut()
            && (crate::is_direct(&phone.state().channel)
                || phone.state().channel.starts_with("inbox/"))
        {
            phone.say(text);
        }
        self.settle();
    }

    /// Sends files with a message to the channel or conversation in view, once
    /// they are there. See [`State::check_file`] and [`State::sending`].
    pub fn send_files(&mut self, channel: &str, text: &str, files: Vec<NewFile>) {
        if let Some(session) = self.viewing(channel) {
            session.send_files(text, files);
        }
        self.settle();
    }

    /// Changes their mind about one of [`State::sending`].
    pub fn cancel_sending(&mut self, channel: &str, id: u64) {
        if let Some(session) = self.viewing(channel) {
            session.cancel_sending(id);
        }
        self.settle();
    }

    /// Gets the content of a file, or its preview. [`Output::File`] tells how
    /// that goes.
    pub fn load_file(&mut self, from: &Attachment, file: &StoredFile) {
        if let Some(session) = self.holding(from) {
            session.load_file(from, file);
        }
        self.settle();
    }

    pub fn cancel_file(&mut self, from: &Attachment, file: &StoredFile) {
        if let Some(session) = self.holding(from) {
            session.cancel_file(&file.id);
        }
        self.settle();
    }

    /// The session that can get this file.
    fn holding(&mut self, file: &Attachment) -> Option<&mut Session> {
        if self.phone.is_some()
            && self
                .viewing(&file.scope)
                .is_some_and(|it| it.state().server == file.server)
        {
            return self.viewing(&file.scope);
        }
        let main = self.main_mut();
        (main.state().server == file.server).then_some(main)
    }

    pub fn set_direct_keep(&mut self, limit: Limit) {
        if let Some(phone) = self.phone_mut() {
            phone.set_keep(limit);
        }
        self.settle();
    }

    pub fn load_earlier_direct(&mut self) {
        if let Some(phone) = self.phone_mut() {
            phone.load_earlier();
        }
        self.settle();
    }

    /// Joins voice in the private conversation that the user looks at, which has
    /// the others ring unless a call goes on or rings already. Or hangs
    /// up wherever they are in one. There is only one call at a time. In a world
    /// with proximity voice, people nearby go on hearing the user.
    pub fn set_call(&mut self, on: bool) {
        if on
            && !self
                .phone()
                .is_some_and(|state| crate::is_direct(&state.channel) && state.can_call())
        {
            return;
        }
        let shown = self.phone.clone().filter(|_| on);
        for phone in &mut self.phones {
            if Some(&phone.destination) != shown.as_ref() {
                phone.session.set_voice(false);
                continue;
            }
            let state = phone.session.state();
            let direct = state.directs.get(&state.channel);
            let is_going_on = direct.is_some_and(|it| !it.talking.is_empty())
                || state.ringing.iter().any(|it| {
                    (&it.server, &it.scope) == (&phone.destination.url, &phone.destination.channel)
                });
            phone.session.call(!is_going_on);
        }
        if self.hearing.is_none() && self.call().is_some() {
            self.hang_up_channels();
        }
        self.settle();
    }

    /// Hides a user and their agents everywhere, or no longer. Servers that can
    /// remember it do so, for the user's other devices.
    pub fn block(&mut self, user: [u8; 32], handle: &str, blocked: bool) {
        let mut remembers = false;
        for session in self.open() {
            remembers |= session.state().is_online() && session.listed_blocks().is_some();
            session.block(user, blocked);
        }
        remembers |= self.block_contact(user, blocked);
        self.blocked.remove(&user);
        if blocked && !remembers {
            self.blocked.insert(user, handle.into());
        }
        self.settle();
    }

    /// The channel or private conversation in view, if that is this one.
    fn viewing(&mut self, channel: &str) -> Option<&mut Session> {
        let session = match self.phone {
            Some(_) => self.phone_mut()?,
            None => self.main_mut(),
        };
        (session.state().channel == channel).then_some(session)
    }

    /// Erases a message for everyone, by its number. See [`State::may_erase`].
    pub fn erase(&mut self, channel: &str, number: u64) {
        if let Some(session) = self.viewing(channel) {
            session.erase(number);
        }
        self.settle();
    }

    /// Tells the server's owners about someone in the channel in view. What they
    /// said matters if there is no number.
    pub fn report(
        &mut self,
        channel: &str,
        user: [u8; 32],
        number: u64,
        (text, files): (&str, &[Attachment]),
        reason: &str,
    ) {
        if let Some(session) = self.viewing(channel) {
            session.report(user, number, text, files, reason);
        }
        self.settle();
    }

    /// Hides whomever the user has blocked according to any of the servers.
    fn follow_blocks(&mut self) {
        let mut blocked = self.blocked.clone();
        for session in self.sessions() {
            blocked.extend(session.listed_blocks().cloned().unwrap_or_default());
        }
        for book in self.books.values() {
            let people = book.contacts.blocked.iter();
            blocked.extend(people.map(|it| (it.account, it.handle.clone())));
        }
        let known = &self.host.state().blocked;
        let new: Vec<_> = blocked
            .keys()
            .filter(|it| !known.contains_key(*it))
            .collect();
        let new = new.into_iter().map(|it| Output::Erase(Erase::Author(*it)));
        self.outputs.extend(new);
        for session in self.sessions() {
            session.set_blocked(&blocked);
        }
    }

    fn hang_up_channels(&mut self) {
        self.open().for_each(|session| session.set_voice(false));
    }

    pub fn say(&mut self, text: &str) {
        self.main_mut().say(text);
        self.settle();
    }

    /// See [`Session::set_keep`].
    pub fn set_keep(&mut self, limit: Limit) {
        self.main_mut().set_keep(limit);
        self.settle();
    }

    /// See [`Session::load_earlier`].
    pub fn load_earlier(&mut self) {
        self.main_mut().load_earlier();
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
        if self.host.state().captioning != on {
            self.capture += 1;
        }
        self.sessions().for_each(|session| session.set_captions(on));
        self.captioned = None;
    }

    /// Shows people what the user is saying. Until it is `done`, each call
    /// replaces the text before.
    pub fn caption(&mut self, text: &str, done: bool) {
        if !self.state().captioning || self.state().muted || !self.is_talking() {
            return;
        }
        self.sessions()
            .for_each(|session| session.set_caption_problem(None));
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
            self.sessions()
                .for_each(|session| session.set_caption_problem(Some(why)));
        }
        self.captioned = None;
    }

    fn publish_utterance(&mut self, id: u64, text: &str, spoken: bool) {
        if spoken {
            for phone in &mut self.phones {
                if phone.session.state().in_voice {
                    phone.session.utter(id, text, true);
                }
            }
            if !self.at(self.talking()).state().in_voice {
                return self.settle();
            }
        }
        let secluded = self.secluded;
        let main = self.at_mut(self.talking());
        if secluded {
            main.note(id, text, spoken);
        } else {
            main.utter(id, text, spoken);
        }
        // Nobody there can see those who are not in voice.
        let audible = |visit: &&mut Visit| visit.volume > 0.0 && visit.session.state().in_voice;
        for visit in self.visits.iter_mut().filter(audible) {
            visit.session.utter(id, text, spoken);
        }
        self.settle();
    }

    /// Joins voice on the server that the user looks at, which ends it anywhere
    /// else, or leaves it wherever they are.
    pub fn set_voice(&mut self, in_voice: bool) {
        let shown = self.place(&self.shown);
        if self.hearing.is_none() {
            let phones = self.phones.iter_mut();
            phones.for_each(|it| it.session.set_voice(false));
        }
        if in_voice {
            self.main_mut().set_voice(true);
        }
        if !in_voice || self.main().state().in_voice {
            for place in std::iter::once(None).chain((0..self.behind.len()).map(Some)) {
                if !in_voice || place != shown {
                    self.at_mut(place).set_voice(false);
                }
            }
        }
        self.settle();
    }

    /// Shows something to people wherever the user is in voice, which
    /// [`Self::voice`] tells. Returns the place for it in the connection.
    pub fn share(&mut self, kind: ShareKind, sound: bool) -> Option<usize> {
        let place = self.voice_mut().share(kind, sound);
        self.settle();
        place
    }

    pub fn stop_share(&mut self, place: usize) {
        self.voice_mut().stop_share(place);
        self.settle();
    }

    /// Watches one of the shares there, or no longer does.
    pub fn watch(&mut self, number: u32, size: Option<ShareSize>) {
        self.voice_mut().watch(number, size);
        self.settle();
    }

    /// Watches it in full size, and any others only in the small one.
    pub fn enlarge(&mut self, number: u32) {
        let shares = self.voice().shares.iter();
        let large = shares.filter(|it| it.watching == Some(ShareSize::Full));
        for other in large.map(|it| it.number).collect::<Vec<_>>() {
            if other != number {
                self.watch(other, Some(ShareSize::Small));
            }
        }
        self.watch(number, Some(ShareSize::Full));
    }

    /// The session that [`Self::voice`] shows.
    fn voice_mut(&mut self) -> &mut Session {
        let mut phones = self.phones.iter();
        let call = phones.position(|it| it.session.state().in_voice);
        match call.filter(|_| self.hearing.is_none()) {
            Some(index) => &mut self.phones[index].session,
            None => self.at_mut(self.talking()),
        }
    }

    pub fn set_muted(&mut self, muted: bool) {
        if self.host.state().muted != muted {
            self.capture += 1;
            self.captioned = None;
        }
        self.sessions().for_each(|session| session.set_muted(muted));
        self.settle();
    }

    /// See [`Session::set_alias`]. It is the same everywhere.
    pub fn set_alias(&mut self, alias: &str) {
        self.alias = alias.into();
        self.sessions().for_each(|session| session.set_alias(alias));
        self.settle();
    }

    /// See [`Session::set_invite`]. It is for the host.
    pub fn set_invite(&mut self, code: String) {
        self.host.set_invite(code);
    }

    /// See [`Session::create_invite`].
    pub fn create_invite(&mut self, people: u32, channel: &str, history: bool) {
        self.main_mut().create_invite(people, channel, history);
        self.settle();
    }

    /// See [`Session::set_rules`].
    pub fn set_rules(&mut self, rules: Rules) {
        self.main_mut().set_rules(rules);
        self.settle();
    }

    /// See [`Session::set_inviting`].
    pub fn set_inviting(&mut self, inviting: &Inviting) {
        self.main_mut().set_inviting(inviting);
        self.settle();
    }

    /// See [`Session::create_channel`].
    pub fn create_channel(&mut self, name: &str, private: bool) {
        self.main_mut().create_channel(name, private);
        self.settle();
    }

    /// See [`Session::set_channel`].
    pub fn set_channel(&mut self, name: &str, private: bool, inviting: &Inviting) {
        self.main_mut().set_channel(name, private, inviting);
        self.settle();
    }

    /// See [`Session::remove_channel`].
    pub fn remove_channel(&mut self, name: &str) {
        self.main_mut().remove_channel(name);
        self.settle();
    }

    /// See [`Session::revoke`].
    pub fn revoke(&mut self, name: &str, user: Option<[u8; 32]>) {
        self.main_mut().revoke(name, user);
        self.settle();
    }

    /// See [`Session::watch_channel`]. It is for the server that the user looks
    /// at, and ends for any other.
    pub fn watch_channel(&mut self, name: Option<&str>) {
        let shown = self.shown.clone();
        for session in self.open() {
            let is_shown = session.state().server == shown;
            session.watch_channel(name.filter(|_| is_shown));
        }
        self.settle();
    }

    /// See [`Session::set_discoverable`].
    pub fn set_discoverable(&mut self, on: bool) {
        self.main_mut().set_discoverable(on);
        self.settle();
    }

    /// See [`Session::search_people`].
    pub fn search_people(&mut self, text: &str) {
        self.main_mut().search_people(text);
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

    /// See [`Session::watch_members`]. It is for the server that the user looks
    /// at, and ends for any other.
    pub fn watch_members(&mut self, watch: bool) {
        let shown = self.shown.clone();
        for session in self.open() {
            session.watch_members(watch && session.state().server == shown);
        }
        self.settle();
    }

    pub fn dismiss_invite(&mut self) {
        self.main_mut().dismiss_invite();
    }

    /// See [`Session::set_pass`]. It is for the host.
    pub fn set_pass(&mut self, pass: Vec<u8>) {
        self.host.set_pass(pass);
        self.settle();
    }

    /// Switches between spatial and ordinary channels after leaving voice and visits.
    pub fn set_hearing(&mut self, hearing: Option<Hearing>) {
        self.hearing = hearing;
        self.pose = None;
        self.host.set_hearing(hearing);
        for visit in &mut self.behind {
            visit.session.set_hearing(hearing);
        }
    }

    /// Cheap enough to call every frame.
    pub fn set_pose(&mut self, pose: Pose) {
        self.pose = Some(pose);
        self.main_mut().set_pose(pose);
    }

    /// See [`Session::set_on_phone`].
    pub fn set_on_phone(&mut self, on_phone: bool) {
        self.main_mut().set_on_phone(on_phone);
    }

    /// Changes something that a channel on the host shares.
    pub fn set_object(&mut self, scope: &str, name: &str, value: Vec<u8>) {
        self.host.set_object(scope, name, value);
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
            session.forget_past();
            session.join(&destination.channel);
            session.set_volume(volume);
            session.set_alias(&self.alias);
            session.set_muted(self.host.state().muted);
            session.set_captions(self.host.state().captioning);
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
    pub fn opened(&mut self) {
        self.login_started = Some(self.ticks);
        self.host.opened(&self.host_url);
        self.settle();
    }

    /// Whether the driver should close a stalled login or a revoked connection.
    pub fn should_disconnect(&self) -> bool {
        self.cancel_redial
            || self
                .login_started
                .is_some_and(|start| match self.host.state().status {
                    Status::SignIn(_) | Status::Refused(_) => true,
                    Status::Online => false,
                    _ => self.ticks - start >= ticks(LOGIN_TIMEOUT),
                })
    }

    /// Returns how long to wait before connecting again, if that is worth it.
    pub fn closed(&mut self, reason: &str) -> Option<Duration> {
        self.login_started = None;
        self.cancel_redial = false;
        let delay = self.host.closed(reason);
        for visit in self
            .behind
            .iter_mut()
            .chain(&mut self.visits)
            .chain(&mut self.phones)
        {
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
                let mut visits = self
                    .behind
                    .iter_mut()
                    .chain(&mut self.visits)
                    .chain(&mut self.phones);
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
        self.host.set_speaking(me, &of(0));
        for visit in self
            .behind
            .iter_mut()
            .chain(&mut self.visits)
            .chain(&mut self.phones)
        {
            visit.session.set_speaking(me, &of(visit.tunnel));
        }
        self.notice_secluded();
    }

    /// Shows in the main channel what people there say only on visits.
    fn notice_secluded(&mut self) {
        for visit in &self.visits {
            self.host.take_over(&visit.session);
        }
    }

    pub fn set_audio(&mut self, description: String) {
        for phone in &mut self.phones {
            phone.session.set_audio(description.clone());
        }
        self.at_mut(self.talking()).set_audio(description);
    }

    /// Answers [`Output::GetPass`].
    pub fn got_pass(&mut self, accounts: &str, grant: Result<Grant, PassProblem>) {
        let now = crate::keys::now();
        let requested = self
            .passes
            .get(accounts)
            .and_then(|pass| pass.requested_ms)
            .unwrap_or(now);
        let renew_at_ms = requested.saturating_add(RENEWAL.as_millis() as u64);
        let grant = if grant.is_ok() && now >= renew_at_ms {
            Err(PassProblem::Failed("the pass arrived too late".into()))
        } else {
            grant
        };
        let wait = match &grant {
            Ok(_) => RENEWAL,
            Err(PassProblem::Failed(_)) => RENEWAL_RETRY,
            Err(PassProblem::SignedOut | PassProblem::Blocked) => Duration::ZERO,
        };
        let due = self.ticks + ticks(wait);
        for session in self.sessions() {
            session.got_pass(accounts, &grant);
        }
        if matches!(grant, Err(PassProblem::SignedOut | PassProblem::Blocked)) {
            if self.host.needs_pass_from(accounts) {
                self.cancel_redial = true;
                for session in self.sessions() {
                    session.set_voice(false);
                }
            }
            for visit in self
                .behind
                .iter_mut()
                .chain(&mut self.visits)
                .chain(&mut self.phones)
            {
                if visit.session.needs_pass_from(accounts) {
                    visit.hang_up("signed out", &mut self.host, &mut self.outputs);
                    visit.due = None;
                }
            }
        }
        let known = Pass {
            grant: grant.ok(),
            due,
            renew_at_ms,
            requested_ms: None,
        };
        self.passes.insert(accounts.into(), known);
        self.settle();
    }

    /// Completes an exchange with the account service, never the chat server.
    pub fn got_keys(&mut self, id: [u8; 32], answer: Option<Vec<u8>>) {
        for session in self.sessions() {
            session.got_keys(&id, answer.as_deref());
        }
        self.settle();
    }

    pub(crate) fn sessions(&mut self) -> impl Iterator<Item = &mut Session> {
        let visits = self
            .behind
            .iter_mut()
            .chain(&mut self.visits)
            .chain(&mut self.phones);
        std::iter::once(&mut self.host).chain(visits.map(|visit| &mut visit.session))
    }

    /// Sees to it that every server gets the passes it needs.
    fn follow_passes(&mut self) {
        let now = self.ticks;
        let expired = self
            .sessions()
            .filter_map(Session::take_expired_pass)
            .collect::<Vec<_>>();
        for accounts in expired {
            if let Some(known) = self.passes.get_mut(&accounts) {
                known.grant = None;
                known.due = now;
            }
        }
        let sessions = self.sessions();
        let wanted: BTreeSet<(String, bool)> = sessions
            .filter_map(|session| match session.awaits_pass() {
                Some(accounts) => Some((accounts.into(), true)),
                None => Some((session.uses_accounts()?.into(), false)),
            })
            .collect();
        for (accounts, at_login) in wanted {
            let known = self.passes.entry(accounts.clone()).or_default();
            let wall = crate::keys::now();
            let due = now >= known.due || (known.grant.is_some() && wall >= known.renew_at_ms);
            if at_login
                && !due
                && let Some(grant) = known.grant.clone()
            {
                for session in self.sessions() {
                    if session.awaits_pass().is_some() {
                        session.got_pass(&accounts, &Ok(grant.clone()));
                    }
                }
            } else if known.requested_ms.is_none() && due {
                known.requested_ms = Some(wall);
                self.outputs.push_back(Output::GetPass(accounts));
            }
        }
    }

    /// Handles everything that depends on time. Call once per [`TICK`].
    pub fn tick(&mut self) {
        self.tick_elapsed(TICK);
    }

    /// Account for sleep and throttled timers without replaying missed media ticks.
    pub fn tick_elapsed(&mut self, elapsed: Duration) {
        let elapsed = elapsed.min(Duration::from_secs(86400));
        self.ticks += (elapsed.as_nanos() / TICK.as_nanos()).max(1) as u64;
        self.host.tick();
        for visit in self
            .behind
            .iter_mut()
            .chain(&mut self.visits)
            .chain(&mut self.phones)
        {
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
        let mut visits = self
            .behind
            .iter_mut()
            .chain(&mut self.visits)
            .chain(&mut self.phones);
        visits.find(|visit| is(tunnel, visit.tunnel))
    }

    /// Deals with the consequences of any change.
    pub(crate) fn settle(&mut self) {
        self.follow_blocks();
        self.follow_rings();
        self.follow_alerts();
        self.settle_phones();
        let in_voice = self.at(self.talking()).state().in_voice;
        for visit in &mut self.visits {
            visit.session.set_voice(in_voice);
        }
        if self.host.state().is_online() {
            for visit in self
                .behind
                .iter_mut()
                .chain(&mut self.visits)
                .chain(&mut self.phones)
            {
                if visit.due.is_some_and(|due| due <= self.ticks) {
                    self.last_tunnel += 1;
                    visit.open(self.last_tunnel, &self.host_url, &mut self.host);
                }
            }
        }
        self.follow_passes();
        self.follow_contacts();
        self.notice_secluded();
        let mut queued = 0..self.outputs.len();
        for visit in &mut self.behind {
            visit.session.follow(&self.host.state().status);
            visit.flush(true, &mut self.host, &mut self.outputs);
        }
        for visit in &mut self.visits {
            visit.flush(false, &mut self.host, &mut self.outputs);
        }
        // They get what is new themselves.
        let phones = self
            .phones
            .iter()
            .filter(|it| it.session.state().is_online());
        let open: HashSet<_> = phones.map(|it| it.destination.clone()).collect();
        let is_double = |output: &Output| match output {
            Output::Chat(chat) => open.contains(&Destination {
                url: chat.server.clone(),
                channel: chat.channel.clone(),
            }),
            _ => false,
        };
        while let Some(output) = self.host.poll() {
            self.outputs.push_back(output);
        }
        // Earlier inputs may already have queued the conversation's own copy.
        if !open.is_empty() {
            self.outputs
                .retain(|output| queued.next().is_some() || !is_double(output));
        }
        for phone in &mut self.phones {
            phone.session.follow(&self.host.state().status);
            phone.flush(true, &mut self.host, &mut self.outputs);
        }
        self.follow_routes();
        while let Some(output) = self.host.poll() {
            self.outputs.push_back(output);
        }
    }

    /// Opens what the user asked for, and closes what they are done with.
    fn settle_phones(&mut self) {
        if let Some(scope) = self.main_mut().take_opened() {
            self.show_direct(&scope);
        }
        if let Some(wanted) = self
            .phone
            .clone()
            .filter(|it| self.attentive && crate::is_direct(&it.channel))
        {
            if let Some(phone) = self.phone_mut() {
                phone.read_direct(&wanted.channel, true);
            }
            let place = self.place(&wanted.url);
            self.at_mut(place).read_direct(&wanted.channel, false);
        } else if self.attentive
            && let Some(wanted) = self.phone.clone()
            && !wanted.channel.starts_with("inbox/")
            && self.phone().is_some_and(|state| {
                state.channel == wanted.channel && state.is_online() && state.closed.is_none()
            })
        {
            let place = self.place(&wanted.url);
            self.at_mut(place).clear_mention(&wanted.channel);
        }
        let mut index = 0;
        let mut problems = Vec::new();
        while index < self.phones.len() {
            let phone = &mut self.phones[index];
            let is_shown = Some(&phone.destination) == self.phone.as_ref();
            if let Some(why) = phone.session.take_send_problem()
                && (!is_shown || !phone.session.state().is_online())
            {
                let place = match &phone.destination.channel {
                    name if crate::is_direct(name) || name.starts_with("inbox/") => {
                        "Private message".into()
                    }
                    name => format!("#{name}"),
                };
                problems.push(format!("{place}: {why}"));
            }
            if is_shown || phone.session.state().in_voice || phone.session.sending() {
                index += 1;
                continue;
            }
            phone.hang_up("", &mut self.host, &mut self.outputs);
            let mut phone = self.phones.remove(index);
            let past = phone.session.take_past();
            self.pasts.insert(phone.destination, past);
        }
        for problem in problems {
            match self.phone_mut() {
                Some(phone) => phone.notice(&problem),
                None => self.main_mut().notice(&problem),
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

    /// Connects again, although the server had turned the user away.
    fn reopen(&mut self, host: &mut Session, outputs: &mut VecDeque<Output>) {
        self.hang_up("", host, outputs);
        self.due = Some(0);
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
                Output::Media {
                    link,
                    sender,
                    voice_id,
                    key,
                } => Output::Media {
                    link: number(tunnel, link),
                    sender,
                    voice_id,
                    key,
                },
                Output::Video {
                    link,
                    place,
                    number: share,
                    key,
                } => Output::Video {
                    link: number(tunnel, link),
                    place,
                    number: share,
                    key,
                },
                // What people say on visits is in their `Member::remark`.
                Output::Chat(_) | Output::Erase(_) if !is_main => continue,
                // Only the host's concern the user.
                Output::Object(_) => continue,
                Output::Chat(_)
                | Output::Erase(_)
                | Output::Alert(_)
                | Output::Calm(_)
                | Output::File(_)
                | Output::GetPass(_)
                | Output::Keys { .. }
                | Output::Contacts { .. }
                | Output::Reconnect => output,
            };
            outputs.push_back(output);
        }
    }
}

pub(crate) fn ticks(duration: Duration) -> u64 {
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

        fn online(hearing: Option<Hearing>) -> Self {
            let mut world = Self::new(Client::new(identity(7), HOST, hearing));
            world.client.join("tower");
            world.client.opened();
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
                muted: false,
            }),
        ]
    }

    #[test]
    fn visits_log_in_through_the_host_and_never_directly() {
        let mut world = World::online(None);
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
        let mut world = World::online(Some(falloff.into()));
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
    fn agents_are_not_taken_for_their_people() {
        let mut world = World::online(None);
        world.visit(&[("ws://a.example", "x", 1.0)]);
        world.from(1, ready());
        let arrives = |id: &str, scope: &str, seed: u8, handle: &str| {
            let [Body::PresenceEvent(event), _] = arrival(scope, id, seed) else {
                unreachable!();
            };
            let handle = handle.into();
            Body::PresenceEvent(pb::PresenceEvent { handle, ..event })
        };
        // The user's own, that of someone in the tower, and one in the tower.
        world.from(1, arrives("own", "x", 7, "Me/scout"));
        world.from(1, arrives("other", "x", 2, "Ann/scout"));
        world.from(1, arrives("walking", "x", 2, "Ann/walker"));
        world.host_sends(arrives("ann", "tower", 2, "Ann"));
        world.host_sends(arrives("body", "tower", 2, "Ann/Walker"));
        let mut guests: Vec<_> = world.guests().into_iter().map(|it| it.1).collect();
        guests.sort();
        assert_eq!(guests, ["other", "own"]);
    }

    #[test]
    fn visits_come_back_after_either_connection_is_lost() {
        let mut world = World::online(None);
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
        world.client.opened();
        world.collect();
        assert!(!world.tunnels.contains_key(&3));
        world.host_sends(ready());
        assert!(world.tunnels.contains_key(&3));
        // Late news from earlier tunnels is ignored.
        world.arrives(1, "x", "ann", 1);
        assert_eq!(world.guests().len(), 0);
    }

    #[test]
    fn other_servers_open_through_the_host() {
        const A: &str = "wss://a.example";
        let mut world = World::online(None);
        world.client.set_alias("Me");
        world.client.show(A, "hall");
        world.collect();
        assert_eq!(world.tunnels[&1].0, A);
        assert_eq!(world.client.state().status, Status::Connecting);
        world.from(1, ready());
        let state = world.client.state();
        assert_eq!((&*state.server, &*state.channel), (A, "hall"));
        assert!(state.is_online() && state.alias == "Me");
        world.client.say("hi");
        world.collect();
        world.arrives(1, "hall", "ann", 1);
        let said = |body: &Body| matches!(body, Body::TextPublish(_));
        assert!(world.tunnels[&1].1.iter().any(said));
        assert!(!world.host.iter().any(said));

        // What happens on the host still arrives.
        world.client.show(HOST, "");
        assert_eq!(world.client.state().channel, "tower");
        world.outputs.clear();
        world.host_sends(Body::Error(pb::Error::default()));
        let [Output::Chat(chat)] = &world.outputs[..] else {
            panic!("{:?}", world.outputs);
        };
        assert_eq!(chat.server, HOST);

        world.client.show(A, "");
        world.client.keep_open(&[A.into()]);
        assert_eq!(world.client.state().server, A);
        world.client.keep_open(&[]);
        world.collect();
        assert_eq!(world.client.state().server, HOST);
        assert!(world.tunnels.is_empty());
    }

    #[test]
    fn whoever_the_host_turns_away_gets_nowhere() {
        let mut world = World::online(None);
        world.client.show("wss://a.example", "hall");
        assert!(world.client.closed("lost").is_some());
        assert!(!world.client.state().is_online());
        world.client.opened();
        world.host_sends(Body::Error(pb::Error {
            code: "untrusted_key".into(),
            message: "unknown key".into(),
        }));
        assert!(world.client.closed("closed").is_none());
        let refused = Status::Refused("unknown key".into());
        assert_eq!(world.client.state().status, refused);
    }

    #[test]
    fn voice_stays_where_it_is_until_the_user_moves_it() {
        const A: &str = "wss://a.example";
        let mut world = World::online(None);
        world.client.set_voice(true);
        world.client.set_muted(true);
        for body in arrival("tower", "bob", 2) {
            world.host_sends(body);
        }
        world.client.show(A, "hall");
        world.collect();
        world.from(1, ready());
        world.arrives(1, "hall", "ann", 1);
        assert!(!world.client.state().in_voice);
        assert_eq!(world.client.voice().server, HOST);
        let bob = (voice_number(0, 5), Gains::FULL);
        assert_eq!(world.client.gains(), [bob]);
        let tunnels = |world: &World| {
            let listeners = world.client.listeners().into_iter();
            listeners.map(|link| link >> 32).collect::<Vec<_>>()
        };
        assert_eq!(tunnels(&world), [0]);
        world.client.set_audio("live".into());
        assert_eq!(world.client.voice().audio, "live");

        world.client.set_voice(true);
        world.collect();
        assert_eq!(world.client.voice().server, A);
        assert!(world.client.voice().muted);
        let stopped = |body: &Body| matches!(body, Body::VoiceStop(_));
        assert!(world.host.iter().any(stopped));
        let ann = (voice_number(1 << 32, 5), Gains::FULL);
        assert_eq!(world.client.gains(), [ann]);
        assert_eq!(tunnels(&world), [1]);

        world.client.show(HOST, "");
        world.client.set_voice(false);
        assert!(!world.client.voice().in_voice);
        world.collect();
        assert!(world.tunnels[&1].1.iter().any(stopped));
    }

    #[test]
    fn a_home_channel_invite_can_be_accepted_without_leaving_tower_voice() {
        let mut world = World::online(None);
        world.client.set_voice(true);
        for input in [
            "https://elsewhere/#invite=ch-1",
            "cafe",
            "https://elsewhere",
            "ch-url/",
            &pb::invite_link(HOST, "cafe"),
        ] {
            world.client.preview_home_channel_invite(input);
        }
        world.collect();
        assert!(!world.host.iter().any(|b| matches!(b, Body::InviteLook(_))));
        world
            .client
            .preview_home_channel_invite(&pb::invite_link(HOST, "ch-1"));
        world.collect();
        assert!(
            world
                .host
                .iter()
                .any(|b| matches!(b, Body::InviteLook(it) if it.code=="ch-1"))
        );
        let preview = Body::InvitePreview(pb::InvitePreview {
            code: "ch-1".into(),
            channel: "den".into(),
            ..Default::default()
        });
        world.host_sends(preview.clone());
        world.client.decline_invite();
        world.client.accept_invite_in_place();
        world.collect();
        assert!(
            !world
                .host
                .iter()
                .any(|b| matches!(b, Body::InviteAccept(_)))
        );
        world.host_sends(preview);
        world.client.accept_invite_in_place();
        world.host_sends(Body::ChannelList(pb::ChannelList {
            channels: vec![pb::Channel {
                name: "den".into(),
                ..Default::default()
            }],
            ..Default::default()
        }));
        assert!(
            world
                .host
                .iter()
                .any(|b| matches!(b, Body::InviteAccept(it) if it.code=="ch-1"))
        );
        assert!(world.client.state().preview.is_none());
        assert_eq!(world.client.state().channel, "tower");
        assert!(world.client.state().in_voice);
        assert!(!world.outputs.iter().any(|o| matches!(o, Output::Reconnect)));
    }

    #[test]
    fn an_invite_opens_a_server_that_wants_one() {
        const A: &str = "wss://a.example";
        let mut world = World::online(None);
        world.client.show(A, "hall");
        world.collect();
        let refuse = |world: &mut World, tunnel| {
            let error = pb::Error {
                code: "invite_required".into(),
                message: "you need an invite".into(),
            };
            world.from(tunnel, Body::Error(error));
        };
        refuse(&mut world, 1);
        assert!(world.client.state().needs_invite);
        world.client.use_invite("https://b.example/#invite=c0de");
        world.collect();
        assert_eq!(world.tunnels.len(), 1);
        let why = world.client.state().status.trouble().unwrap();
        assert!(why.contains("another server"), "{why}");

        world.client.use_invite("https://a.example/#invite=c0de");
        world.collect();
        assert_eq!(world.tunnels.keys().collect::<Vec<_>>(), [&2]);
        assert!(!world.client.state().needs_invite);
        world.from(2, Body::ServerHello(pb::ServerHello::default()));
        let proves = |body: &Body| matches!(body, Body::AuthProof(it) if it.invite == "c0de");
        assert!(world.tunnels[&2].1.iter().any(proves));

        // Asking again is a way to try again.
        refuse(&mut world, 2);
        world.client.show(A, "");
        world.collect();
        assert!(world.tunnels.contains_key(&3));
    }

    #[test]
    fn utterances_go_wherever_the_voice_does() {
        let mut world = World::online(None);
        world.visit(&[("ws://a.example", "x", 0.4), ("ws://b.example", "x", 0.0)]);
        for tunnel in [1, 2] {
            world.from(tunnel, ready());
        }
        let count = |sent: &[Body]| {
            let sent = sent.iter();
            sent.filter(|it| matches!(it, Body::UtterancePublish(_)))
                .count()
        };
        world.client.utter("hello");
        world.collect();
        assert_eq!(count(&world.host), 1);
        assert_eq!(count(&world.tunnels[&1].1), 0, "nobody there can see them");
        world.client.set_voice(true);
        world.client.utter("hello");
        world.collect();
        assert_eq!(count(&world.host), 2);
        assert_eq!(count(&world.tunnels[&1].1), 1);
        assert_eq!(count(&world.tunnels[&2].1), 0);
    }

    #[test]
    fn only_people_there_learn_what_is_said_on_another_server() {
        let hearing = Falloff {
            near: 1.0,
            far: 10.0,
        };
        let mut world = World::online(Some(hearing.into()));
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
        let mut world = World::online(None);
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
        let mut world = World::online(None);
        let sent = |world: &mut World, act: &dyn Fn(&mut Client)| {
            let before = world.host.len();
            act(&mut world.client);
            world.collect();
            let sent = world.host[before..].iter().filter_map(|body| match body {
                Body::UtterancePublish(it) => {
                    if it.spoken {
                        assert!(it.text.is_empty());
                        assert!(it.caption.is_some());
                    }
                    Some((it.utterance_id, it.text.clone(), it.spoken))
                }
                _ => None,
            });
            sent.collect::<Vec<_>>()
        };
        assert_eq!(sent(&mut world, &|it| it.caption("off", true)), []);
        world.client.set_captions(true);
        assert_eq!(sent(&mut world, &|it| it.caption("out of voice", true)), []);
        world.client.set_voice(true);
        let good = sent(&mut world, &|it| {
            it.caption("good", false);
            it.caption("good morning", true);
            it.caption("all", false);
        });
        let spoken = |id, _: &str| (id, String::new(), true);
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
            client.opened();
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
                ..Default::default()
            }
        };

        let mut client = Client::new(identity(1), HOST, None);
        hello(&mut client);
        assert_eq!(drain(&mut client).0, 1);
        client.tick();
        assert_eq!(drain(&mut client).0, 0, "one request at a time");
        client.got_pass(ACCOUNTS, Err(PassProblem::Failed("offline".into())));
        client.tick_elapsed(RENEWAL_RETRY - TICK);
        assert_eq!(drain(&mut client).0, 0, "wait before retrying");
        client.tick();
        assert_eq!(drain(&mut client).0, 1, "retry the pending challenge");
        client.got_pass(ACCOUNTS, Err(PassProblem::SignedOut));
        assert_eq!(client.state().status, Status::SignIn(ACCOUNTS.into()));
        client.tick_elapsed(RENEWAL);
        assert_eq!(drain(&mut client).0, 0, "stop after denial");
        assert!(client.should_disconnect());
        assert_eq!(client.closed("closed"), None);

        // A server cannot collect passes for others.
        hello(&mut client);
        assert_eq!(drain(&mut client).0, 1);
        client.got_pass(ACCOUNTS, Ok(pass("other.example:443")));
        assert!(drain(&mut client).1.is_empty());
        assert!(matches!(client.state().status, Status::Refused(_)));
        assert_eq!(client.state().alias, "");

        let mut client = Client::new(identity(1), HOST, None);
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

        let expired = Body::Error(pb::Error {
            code: "pass_expired".into(),
            ..Default::default()
        });
        client.received(&Envelope::new(0, expired.clone()).encode_to_vec());
        assert!(client.closed("expired").is_some());
        hello(&mut client);
        let (requests, sent) = drain(&mut client);
        assert_eq!(requests, 1, "replace even a recently cached pass");
        assert!(!sent.iter().any(|body| matches!(body, Body::AuthProof(_))));
        client.got_pass(ACCOUNTS, Ok(pass("host.example:1")));
        client.received(&Envelope::new(0, ready()).encode_to_vec());
        drain(&mut client);
        client.tick_elapsed(RENEWAL * 4);
        assert_eq!(drain(&mut client).0, 1, "one renewal after sleep");
        client.got_pass(ACCOUNTS, Err(PassProblem::Failed("offline".into())));
        assert!(client.state().is_online());
        client.tick_elapsed(RENEWAL_RETRY);
        assert_eq!(drain(&mut client).0, 1, "retry while still connected");
        client.got_pass(ACCOUNTS, Ok(pass("host.example:1")));
        assert!(matches!(&drain(&mut client).1[..], [Body::PassRenewal(_)]));
        client.received(&Envelope::new(0, expired).encode_to_vec());
        assert_eq!(drain(&mut client).0, 1, "renew after online expiry");
        client.got_pass(ACCOUNTS, Err(PassProblem::SignedOut));
        assert!(client.should_disconnect());
        assert_eq!(client.closed("revoked"), None);
        assert_eq!(client.state().status, Status::SignIn(ACCOUNTS.into()));
        client.tick_elapsed(RENEWAL);
        assert_eq!(drain(&mut client).0, 0);

        // A renewal can finish after the WebSocket has already scheduled a retry.
        hello(&mut client);
        drain(&mut client);
        client.got_pass(ACCOUNTS, Ok(pass("host.example:1")));
        client.received(&Envelope::new(0, ready()).encode_to_vec());
        client.join("music");
        client.set_voice(true);
        client.tick_elapsed(RENEWAL);
        assert_eq!(drain(&mut client).0, 1);
        assert!(client.closed("lost").is_some());
        assert!(client.voice().in_voice);
        client.got_pass("https://unrelated.example", Err(PassProblem::SignedOut));
        assert!(!client.should_disconnect());
        assert!(client.voice().in_voice);
        client.got_pass(ACCOUNTS, Err(PassProblem::SignedOut));
        assert!(client.should_disconnect());
        assert!(!client.voice().in_voice);
        assert_eq!(client.state().status, Status::SignIn(ACCOUNTS.into()));
        assert_eq!(client.closed("cancel redial"), None);
        assert!(!client.should_disconnect());
        client.tick_elapsed(RENEWAL);
        assert_eq!(drain(&mut client).0, 0);

        hello(&mut client);
        drain(&mut client);
        client.got_pass(ACCOUNTS, Ok(pass("host.example:1")));
        client.received(&Envelope::new(0, ready()).encode_to_vec());
        client.tick_elapsed(RENEWAL);
        assert_eq!(drain(&mut client).0, 1);
        client.got_pass(ACCOUNTS, Err(PassProblem::Blocked));
        assert!(client.should_disconnect());
        assert_eq!(client.closed("blocked"), None);
        assert!(matches!(&client.state().status, Status::Refused(why) if why.contains("blocked")));
        client.tick_elapsed(RENEWAL);
        assert_eq!(drain(&mut client).0, 0);
    }

    #[test]
    fn a_stalled_login_expires_even_when_heartbeats_arrive() {
        let mut client = Client::new(identity(1), HOST, None);
        client.opened();
        client.tick_elapsed(LOGIN_TIMEOUT - TICK);
        assert!(!client.should_disconnect());
        let beat = Body::Heartbeat(pb::Heartbeat {});
        client.received(&Envelope::new(0, beat).encode_to_vec());
        client.tick();
        assert!(client.should_disconnect());
        assert!(client.closed("timeout").is_some());
        assert!(!client.should_disconnect());
    }

    fn direct(newest: u64, read: u64) -> pb::Direct {
        let person = |handle: &str| pb::Person {
            handle: handle.into(),
            ..Default::default()
        };
        pb::Direct {
            scope: "direct/1".into(),
            people: vec![person("Ann"), person("Bob")],
            newest,
            read,
        }
    }

    fn named() -> Body {
        Body::SessionReady(pb::SessionReady {
            participant_id: "m".into(),
            relayed_voices: 8,
            handle: "Ann".into(),
            inbox: "inbox/1".into(),
            ..Default::default()
        })
    }

    fn with_directs(hearing: Option<Hearing>) -> World {
        let mut world = World::new(Client::new(identity(7), HOST, hearing));
        world.client.join("tower");
        world.client.opened();
        world.host_sends(named());
        let directs = vec![direct(5, 3)];
        world.host_sends(Body::DirectList(pb::DirectList { directs }));
        world
    }

    #[test]
    fn private_delivery_needs_confirmation_even_after_navigation() {
        use sha2::{Digest, Sha256};

        let scope = format!(
            "direct/{}",
            crate::hex(&Sha256::digest(format!(
                "{} {}-bot",
                "01".repeat(32),
                "02".repeat(32)
            )))
        );
        let ready = || {
            Body::SessionReady(pb::SessionReady {
                handle: "Ann".into(),
                user: vec![1; 32].into(),
                participant_id: "m".into(),
                inbox: "inbox/ann".into(),
                ..Default::default()
            })
        };
        for failure in ["timeout", "rejected", "disconnect", "visible", "ok"] {
            let mut world = World::online(None);
            world.host_sends(ready());
            let person = |id, name: &str| pb::Person {
                user: vec![id; 32].into(),
                handle: name.into(),
            };
            world.host_sends(Body::Direct(pb::Direct {
                scope: scope.clone(),
                people: vec![person(1, "Ann"), person(2, "Bob/bot")],
                ..Default::default()
            }));
            world.client.show_direct(&scope);
            world.collect();
            let tunnel = *world.tunnels.keys().next().unwrap();
            world.from(tunnel, ready());
            world.client.say_direct("hello");
            let mut request = None;
            while let Some(output) = world.client.poll() {
                if let Output::Send(data) = output
                    && let Some(Body::GatewayData(to)) = Envelope::decode(&data[..]).unwrap().body
                {
                    let message = Envelope::decode(to.envelope).unwrap();
                    if matches!(message.body, Some(Body::TextPublish(_))) {
                        request = Some(message.request_id);
                    }
                }
            }
            let request = request.unwrap();
            if failure != "visible" {
                world.client.close_direct();
            }
            world.collect();
            assert!(world.tunnels.contains_key(&tunnel));
            world.outputs.clear();
            match failure {
                "timeout" => (0..401).for_each(|_| world.client.tick()),
                "disconnect" | "visible" => {
                    world.host_sends(Body::GatewayClose(pb::GatewayClose {
                        tunnel,
                        reason: "offline".into(),
                    }))
                }
                _ => {
                    let response = if failure == "ok" {
                        Body::Ack(pb::Ack {})
                    } else {
                        Body::Error(pb::Error {
                            message: "rejected".into(),
                            ..Default::default()
                        })
                    };
                    let envelope = Envelope::new(request, response).encode_to_vec().into();
                    world.host_sends(Body::GatewayData(pb::GatewayData { tunnel, envelope }));
                }
            }
            world.collect();
            let notices = world
                .outputs
                .iter()
                .filter_map(|output| match output {
                    Output::Chat(chat) if matches!(chat.entry, crate::Entry::Notice(_)) => {
                        Some(chat.channel.as_str())
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
            match failure {
                "ok" => assert!(notices.is_empty()),
                "visible" => assert_eq!(notices, [scope.as_str()]),
                _ => assert_eq!(notices, ["tower"], "{failure}"),
            }
            if failure != "visible" {
                assert!(world.client.phones.is_empty());
            }
        }
    }

    #[test]
    fn a_conversation_opens_beside_the_channel_and_counts_as_read() {
        let mut world = with_directs(None);
        assert!(
            world
                .host
                .contains(&Body::DirectsRequest(pb::DirectsRequest {}))
        );
        let unread = |world: &World| world.client.state().directs["direct/1"].is_unread();
        assert!(unread(&world));
        world.client.open_direct(&["@bob".into()]);
        world.collect();
        assert_eq!(world.client.phone().unwrap().channel, "direct/1");
        assert_eq!(world.client.state().channel, "tower");
        let (&tunnel, (url, _)) = world.tunnels.iter().next().unwrap();
        assert_eq!(url, HOST);
        world.from(tunnel, named());
        let directs = vec![direct(5, 3)];
        world.from(tunnel, Body::DirectList(pb::DirectList { directs }));
        assert_eq!(world.client.phone().unwrap().title(), "Bob");
        let read = pb::DirectRead {
            scope: "direct/1".into(),
            number: 5,
        };
        let sent = &world.tunnels[&tunnel].1;
        assert!(sent.contains(&Body::DirectRead(read.clone())));
        world.host_sends(Body::DirectRead(read));
        assert!(!unread(&world));

        // Nobody keeps this, and it reaches both connections.
        let text = |text: &str| {
            Body::TextEvent(pb::TextEvent {
                scope: "direct/1".into(),
                handle: "Bob".into(),
                user: vec![9; 32].into(),
                text: text.into(),
                ..Default::default()
            })
        };
        let heard = |world: &mut World| {
            let outputs = std::mem::take(&mut world.outputs).into_iter();
            let is_text = |it: &Output| {
                matches!(it, Output::Chat(chat)
                    if chat.channel == "direct/1" && matches!(chat.entry, crate::Entry::Message { .. }))
            };
            outputs.filter(is_text).count()
        };
        world.host_sends(text("hi"));
        world.from(tunnel, text("hi"));
        assert_eq!(heard(&mut world), 1);
        // A native client can receive several events in a single batch.
        let envelope = Envelope::new(0, text("next")).encode_to_vec().into();
        let data = Body::GatewayData(pb::GatewayData { tunnel, envelope });
        world
            .client
            .received(&Envelope::new(0, data).encode_to_vec());
        world.host_sends(text("next"));
        assert_eq!(heard(&mut world), 1);
        assert!(!unread(&world));
        world.client.close_direct();
        world.collect();
        assert!(world.tunnels.is_empty());
        world.host_sends(text("are you there"));
        assert_eq!(heard(&mut world), 1);
        assert!(unread(&world));
    }

    fn call_event(from: [u8; 32], id: &str, state: pb::CallState) -> pb::CallEvent {
        pb::CallEvent {
            scope: "direct/1".into(),
            call_id: id.into(),
            from: Some(pb::Person {
                user: from.to_vec().into(),
                handle: "Bob".into(),
            }),
            state: state.into(),
            ..Default::default()
        }
    }

    #[test]
    fn calls_ring_until_they_are_answered_or_declined() {
        use pb::CallState::{Answered, Cancelled, Unspecified};
        let mut world = with_directs(None);
        let event = |id, state| Body::CallEvent(call_event([2; 32], id, state));
        world.host_sends(event("a", Unspecified));
        let [ring] = &world.client.state().ringing[..] else {
            panic!("no call");
        };
        assert_eq!((&*ring.title(), ring.quiet), ("Bob is calling", false));
        world.host_sends(event("old", Cancelled));
        assert_eq!(world.client.state().ringing.len(), 1);
        world.client.decline(HOST, "direct/1");
        world.collect();
        let scope = "direct/1".to_string();
        let declined = Body::CallDecline(pb::CallDecline { scope });
        assert!(world.client.state().ringing.is_empty() && world.host.contains(&declined));

        world.host_sends(Body::MuteList(pb::MuteList {
            scopes: vec!["direct/1".into()],
        }));
        world.host_sends(event("b", Unspecified));
        assert!(world.client.state().ringing[0].quiet);
        world.client.answer(HOST, "direct/1");
        world.collect();
        let tunnel = *world.tunnels.keys().next().unwrap();
        world.from(tunnel, named());
        let is_ring = |it: &Body| matches!(it, Body::CallRing(_));
        let sent = &world.tunnels[&tunnel].1;
        assert!(sent.iter().any(|it| matches!(it, Body::VoicePublish(_))));
        assert!(!sent.iter().any(is_ring), "they are on the line already");
        world.host_sends(event("b", Answered));
        assert!(world.client.state().ringing.is_empty() && world.client.call().is_some());

        // Too late, and nobody wants to call back by accident.
        world.client.set_call(false);
        world.client.answer(HOST, "direct/1");
        world.collect();
        assert!(world.client.call().is_none());
    }

    #[test]
    fn calls_have_an_end_even_if_nobody_tells() {
        let mut world = with_directs(None);
        let event = call_event([2; 32], "a", pb::CallState::Unspecified);
        world.host_sends(Body::CallEvent(event));
        (0..990).for_each(|_| world.client.tick());
        assert_eq!(world.client.state().ringing.len(), 1);
        (0..20).for_each(|_| world.client.tick());
        assert!(world.client.state().ringing.is_empty());

        world.client.show_direct("direct/1");
        world.collect();
        let tunnel = *world.tunnels.keys().next().unwrap();
        world.client.set_call(true);
        world.collect();
        world.from(tunnel, named());
        assert!(world.client.call().is_some());
        world.host_sends(Body::GatewayClose(pb::GatewayClose {
            tunnel,
            reason: "offline".into(),
        }));
        assert!(world.client.call().is_none(), "nobody would hear of it");
    }

    #[test]
    fn the_caller_hangs_up_if_nobody_comes() {
        use pb::CallState::{Declined, Missed};
        for state in [Declined, Missed] {
            let mut world = with_directs(None);
            world.client.show_direct("direct/1");
            world.collect();
            let tunnel = *world.tunnels.keys().next().unwrap();
            world.client.set_call(true);
            world.collect();
            let rings = |world: &World| {
                let sent = world.tunnels[&tunnel].1.iter();
                sent.filter(|it| matches!(it, Body::CallRing(_))).count()
            };
            assert_eq!(rings(&world), 0, "not before the server knows them");
            world.from(tunnel, named());
            assert_eq!(rings(&world), 1);
            let phone = world.client.phone().unwrap();
            assert!(phone.calling.contains("Bob"));
            let event = pb::CallEvent {
                declined_by: if state == Declined { "Bob" } else { "" }.into(),
                ..call_event(identity(7).public_key(), "a", state)
            };
            world.from(tunnel, Body::CallEvent(event));
            assert!(world.client.call().is_none(), "{state:?}");
            assert!(world.client.phone().unwrap().calling.is_empty());
        }
    }

    #[test]
    fn alerts_come_only_while_the_user_looks_elsewhere() {
        let mut world = with_directs(None);
        let text = |number, scope: &str, origin: &str| {
            Body::TextEvent(pb::TextEvent {
                scope: scope.into(),
                origin: origin.into(),
                handle: "Bob".into(),
                user: vec![9; 32].into(),
                text: "secret".into(),
                number,
                ..Default::default()
            })
        };
        let alerts = |world: &mut World| {
            let outputs = std::mem::take(&mut world.outputs).into_iter();
            let alerts = outputs.filter_map(|it| match it {
                Output::Alert(alert) => Some(alert.title),
                Output::Calm(tag) => Some(format!("calm {tag}")),
                _ => None,
            });
            alerts.collect::<Vec<_>>()
        };
        world.client.show_direct("direct/1");
        world.collect();
        let tunnel = *world.tunnels.keys().next().unwrap();
        world.from(tunnel, named());
        world.host_sends(text(6, "direct/1", ""));
        assert!(alerts(&mut world).is_empty());

        world.client.set_attentive(false);
        world.tunnels.get_mut(&tunnel).unwrap().1.clear();
        world.from(tunnel, text(7, "direct/1", ""));
        world.host_sends(text(7, "direct/1", ""));
        assert_eq!(alerts(&mut world), ["Bob wrote to you"], "once");
        let is_read = |it: &Body| matches!(it, Body::DirectRead(_));
        assert!(!world.tunnels[&tunnel].1.iter().any(is_read));
        let (scope, number) = ("direct/1".into(), 7);
        world.host_sends(Body::DirectRead(pb::DirectRead { scope, number }));
        let calm = format!("calm {HOST} direct/1");
        assert_eq!(alerts(&mut world), [&*calm], "read on another device");

        world.host_sends(text(1, "inbox/1", "tower"));
        assert_eq!(alerts(&mut world), ["Bob mentioned you in #tower"]);
        world.host_sends(Body::MuteList(pb::MuteList {
            scopes: vec!["direct/1".into(), "tower".into()],
        }));
        world.host_sends(text(2, "inbox/1", "tower"));
        world.host_sends(text(8, "direct/1", ""));
        assert!(alerts(&mut world).is_empty());
        world.client.set_attentive(true);
        world.collect();
        assert_eq!(alerts(&mut world), [format!("calm {HOST} tower")]);
        assert!(world.tunnels[&tunnel].1.iter().any(is_read));
    }

    #[test]
    fn a_private_call_sends_captions_to_the_tower_only_while_in_tower_voice() {
        let hearing = Falloff {
            near: 1.0,
            far: 10.0,
        };
        let mut world = with_directs(Some(hearing.into()));
        world.client.set_captions(true);
        world.client.show_direct("direct/1");
        world.collect();
        let tunnel = *world.tunnels.keys().next().unwrap();
        world.from(tunnel, named());
        world.client.set_call(true);
        let call = world.client.capture_id();
        let captions = |bodies: &[Body]| {
            bodies.iter().filter(|body| {
            matches!(body, Body::UtterancePublish(it) if it.spoken && it.caption.is_some())
        }).count()
        };
        world.client.caption("private", false);
        world.collect();
        assert_eq!(captions(&world.host), 0);
        assert_eq!(captions(&world.tunnels[&tunnel].1), 1);
        world.client.set_voice(true);
        let both = world.client.capture_id();
        assert_ne!(call, both);
        world.client.caption("to both", false);
        world.collect();
        assert_eq!(captions(&world.host), 1);
        assert_eq!(captions(&world.tunnels[&tunnel].1), 2);
        world.client.set_voice(false);
        assert_ne!(both, world.client.capture_id());
        world.client.caption("private again", true);
        world.client.set_muted(true);
        world.client.caption("muted", true);
        world.collect();
        assert_eq!(captions(&world.host), 1);
        assert_eq!(captions(&world.tunnels[&tunnel].1), 3);
    }

    #[test]
    fn leaving_the_tower_forgets_position_and_restores_exclusive_calls() {
        let mut world = with_directs(None);
        let hearing = Falloff {
            near: 1.0,
            far: 10.0,
        };
        world.client.set_hearing(Some(hearing.into()));
        world.client.set_pose(Pose::at([3.0; 3]));
        assert!(world.client.pose.is_some());
        world.client.set_hearing(None);
        assert!(world.client.pose.is_none());
        world.client.join("music");
        world.client.set_voice(true);
        world.client.show_direct("direct/1");
        world.collect();
        world.from(*world.tunnels.keys().next().unwrap(), named());
        world.client.set_call(true);
        assert!(!world.client.state().in_voice);
        assert_eq!(world.client.voice().channel, "direct/1");
    }

    #[test]
    fn a_quiet_channel_only_clears_mentions_while_visible_and_online() {
        let mut world = with_directs(None);
        let mention = |number| {
            Body::TextEvent(pb::TextEvent {
                scope: "inbox/1".into(),
                origin: "music".into(),
                handle: "Bob".into(),
                user: vec![9; 32].into(),
                number,
                ..Default::default()
            })
        };
        world.host_sends(mention(1));
        world.client.show_channel("music");
        world.collect();
        let tunnel = *world.tunnels.keys().next().unwrap();
        assert!(world.client.state().mentioned.contains("music"));
        world.client.set_attentive(false);
        world.from(tunnel, named());
        assert!(world.client.state().mentioned.contains("music"));
        world.client.set_attentive(true);
        assert!(!world.client.state().mentioned.contains("music"));
        world.client.close_direct();
        world.host_sends(mention(2));
        assert!(world.client.state().mentioned.contains("music"));
    }

    #[test]
    fn a_quiet_channel_keeps_tower_voice_and_calls_separate() {
        let hearing = Falloff {
            near: 1.0,
            far: 10.0,
        };
        let mut world = with_directs(Some(hearing.into()));
        world.client.set_voice(true);
        world.client.show_direct("direct/1");
        world.collect();
        let call = *world.tunnels.keys().next().unwrap();
        world.from(call, named());
        world.client.set_call(true);
        world.client.show_channel("music");
        world.collect();
        let chat = *world.tunnels.keys().find(|&&id| id != call).unwrap();
        world.from(chat, named());
        for invalid in ["", "direct/1", "inbox/2", "bad\nname"] {
            world.client.show_channel(invalid);
        }
        world.client.set_call(true);
        world.client.say_direct("private");
        world.collect();
        let sent = &world.tunnels[&chat].1;
        assert!(
            sent.iter()
                .any(|it| matches!(it, Body::Subscribe(s) if s.scope == "music"))
        );
        assert!(!sent.iter().any(|it| matches!(
            it,
            Body::VoicePublish(_) | Body::CallRing(_) | Body::TextPublish(_)
        )));
        assert!(!world.client.phone().unwrap().in_voice);
        world.client.send_files("music", "hello", vec![]);
        world.collect();
        assert!(
            world.tunnels[&chat]
                .1
                .iter()
                .any(|it| matches!(it, Body::TextPublish(p) if p.scope == "music"))
        );
        world.client.close_direct();
        world.collect();
        assert!(!world.tunnels.contains_key(&chat));
        assert!(world.client.voice().in_voice);
        assert_eq!(world.client.call().unwrap().channel, "direct/1");
    }

    #[test]
    fn a_call_goes_on_while_the_user_looks_elsewhere() {
        let falloff = Falloff {
            near: 1.0,
            far: 10.0,
        };
        for hearing in [None, Some(falloff.into())] {
            let mut world = with_directs(hearing);
            world.client.set_voice(true);
            world.client.show_direct("direct/1");
            world.collect();
            let tunnel = *world.tunnels.keys().next().unwrap();
            world.from(tunnel, named());
            // Reading does not end voice in the channel.
            assert!(world.client.voice().in_voice && world.client.call().is_none());
            world.client.set_call(true);
            world.collect();
            assert_eq!(world.client.call().unwrap().channel, "direct/1");
            // Only in 3D do people nearby go on hearing the user.
            assert_eq!(world.client.state().in_voice, hearing.is_some());
            world.client.close_direct();
            world.collect();
            assert!(world.client.phone().is_none() && world.client.call().is_some());
            assert_eq!(world.tunnels.len(), 1);
            world.tunnels.get_mut(&tunnel).unwrap().1.clear();
            world.from(tunnel, Body::Direct(direct(10, 5)));
            assert!(
                !world.tunnels[&tunnel]
                    .1
                    .iter()
                    .any(|body| matches!(body, Body::DirectRead(_)))
            );
            world.client.set_call(false);
            world.collect();
            assert!(world.client.call().is_none() && world.tunnels.is_empty());
            assert_eq!(world.client.state().in_voice, hearing.is_some());
        }
    }

    #[test]
    fn blocked_people_are_neither_seen_nor_heard() {
        let mut world = with_directs(None);
        world.host_sends(Body::BlockList(pb::BlockList::default()));
        let ann = identity(1).public_key();
        for body in arrival("tower", "a", 1) {
            world.host_sends(body);
        }
        world.host_sends(Body::Direct(direct(1, 0)));
        let said = |scope: &str, origin: &str, number| {
            Body::TextEvent(pb::TextEvent {
                scope: scope.into(),
                origin: origin.into(),
                participant_id: "a".into(),
                user: ann.to_vec().into(),
                handle: "Bob".into(),
                text: "hey".into(),
                number,
                ..Default::default()
            })
        };
        world.host_sends(said("tower", "", 0));
        assert!(world.client.state().members["a"].remark.is_some());
        assert_eq!(world.client.state().directs.len(), 1);

        world.host.clear();
        world.outputs.clear();
        world.client.block(ann, "Bob", true);
        world.collect();
        assert!(matches!(&world.host[..], [Body::Block(it)] if it.blocked));
        // It counts once the server says so, as on the user's other devices.
        let list = |people: &[(&str, [u8; 32])]| {
            let people = people.iter().map(|(handle, user)| pb::Person {
                user: user.to_vec().into(),
                handle: (*handle).into(),
            });
            let people = people.collect();
            Body::BlockList(pb::BlockList { people })
        };
        world.host_sends(list(&[("Bob", ann)]));
        assert_eq!(world.outputs, [Output::Erase(Erase::Author(ann))]);
        let state = world.client.state();
        assert!(state.members["a"].blocked && state.members["a"].remark.is_none());
        assert!(state.directs.is_empty());
        let mut gains = world.client.gains().into_iter();
        assert!(gains.all(|(_, gains)| gains == Gains::SILENT));

        world.outputs.clear();
        world.host_sends(said("tower", "", 0));
        world.host_sends(said("inbox/x", "music", 0));
        world.host_sends(Body::UtteranceEvent(pb::UtteranceEvent {
            scope: "tower".into(),
            participant_id: "a".into(),
            utterance_id: 9,
            text: "hey".into(),
            spoken: false,
            caption: None,
        }));
        assert_eq!(world.outputs, []);
        let state = world.client.state();
        assert!(state.mentioned.is_empty() && state.members["a"].remark.is_none());

        world.host_sends(list(&[]));
        let state = world.client.state();
        assert!(!state.members["a"].blocked && state.directs.len() == 1);
        assert!(world.client.gains().iter().any(|it| it.1 == Gains::FULL));
    }

    #[test]
    fn people_can_be_blocked_where_no_server_remembers_it() {
        let mut world = World::online(None);
        for body in arrival("tower", "a", 1) {
            world.host_sends(body);
        }
        world.host.clear();
        let ann = identity(1).public_key();
        world.client.block(ann, "", true);
        world.collect();
        assert!(world.host.is_empty());
        assert!(world.client.state().members["a"].blocked);
        world.client.block(ann, "", false);
        assert!(!world.client.state().members["a"].blocked);
    }
}
