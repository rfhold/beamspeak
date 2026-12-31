use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::time::Duration;

use beamspeak_protocol as pb;
use beamspeak_protocol::{Body, Envelope, Message, Signal, clean_alias, invite_link};
use beamspeak_voice::proximity::{Gains, Hearing, Pose};

use crate::accounts::{self, Grant, PassProblem};
use crate::client::Alert;
use crate::files::{self, Attachment, Loaded, NewFile, StoredFile, Transfers};
use crate::identity::{self, Identity};
use crate::letters::{self, Audience};
use crate::state::{
    Allowed, Channel, ChannelAccess, Contact, Contacts, Direct, Earlier, Inviting, Keep, Limit,
    Link, LinkPhase, Member, OpenInvite, Person, Preview, Relation, Remark, Roster, Rules,
    ShareSize, State, Status, is_direct,
};

mod news;
mod voice_keys;

/// How often to call [`Session::tick`].
pub const TICK: Duration = Duration::from_millis(50);
/// In ticks: every 5 seconds, for owners who look at who has access.
const ROSTER_TICKS: u64 = 100;
/// In ticks: every minute. Consent lasts for three.
const CONSENT_RENEWAL: u64 = 1200;
const CONSENT_RETRY: u64 = 400;
/// In ticks: 8 seconds.
const TIP: u64 = 160;
/// Enough to complete the mention of anyone who takes part.
const MAX_WRITERS: usize = 200;
/// In ticks: 20 seconds to connect, and 2 before trying again.
const LINK_TIMEOUT: u64 = 400;
const LINK_RETRY: u64 = 40;
/// Each voice costs something even while silent.
const MAX_VOICES: usize = 32;

/// In ticks: 5 seconds before asking again for messages that did not come.
const HISTORY_RETRY: u64 = 100;

const MIN_BACKOFF: Duration = Duration::from_millis(250);
const MAX_BACKOFF: Duration = Duration::from_secs(4);

/// How long someone's messages stay under one heading.
const GROUP_MS: i64 = 5 * 60 * 1000;

/// How long remarks stay, in ticks: 4 seconds, and more for long ones.
const REMARK: u64 = 80;
const REMARK_PER_CHAR: u64 = 1;
const MAX_REMARK: u64 = 300;

/// Each client sends at most one voice stream.
const STREAM_ID: &str = "voice";

#[derive(Clone, PartialEq)]
pub struct MediaKey(zeroize::Zeroizing<Vec<u8>>);

impl MediaKey {
    /// An empty slice revokes the key.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl std::fmt::Debug for MediaKey {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("MediaKey")
    }
}

/// Work for whoever drives the session.
#[derive(Debug, Clone, PartialEq)]
pub enum Output {
    /// Send this to the server.
    Send(Vec<u8>),
    /// Start a voice link.
    Open {
        link: u64,
        call: Call,
    },
    /// Pass the remote's answer to the link that offered.
    Answer {
        link: u64,
        sdp: String,
    },
    Close {
        link: u64,
    },
    Media {
        link: u64,
        sender: bool,
        voice_id: u32,
        key: MediaKey,
    },
    /// As [`Self::Media`], for something shared. An empty key means that there
    /// is none any more.
    Video {
        link: u64,
        /// Where the user's own goes, or `None` for what others share.
        place: Option<usize>,
        /// Marks its packets from the relay, as in [`crate::Share::number`].
        number: u32,
        key: MediaKey,
    },
    /// Add this to the chat history.
    Chat(Chat),
    /// Remove this from the chat history.
    Erase(Erase),
    /// Tell the user of this outside of the window.
    Alert(Alert),
    /// Take back the alert with this tag.
    Calm(String),
    /// How it goes with a file that the user wants to see.
    File(Loaded),
    /// Something shared was there already, or has changed.
    Object(Object),
    /// Get a pass from the service at this URL, for [`crate::Client::got_pass`].
    GetPass(String),
    /// Ask the account service for the conversation's public device keys.
    Keys {
        accounts: String,
        id: [u8; 32],
        request: Vec<u8>,
    },
    /// Ask the account service about contacts, for
    /// [`crate::Client::got_contacts`].
    Contacts {
        accounts: String,
        id: [u8; 32],
        request: Vec<u8>,
    },
    /// Connect anew at once, although the server had turned the user away.
    Reconnect,
}

/// What a voice link leads to, and who begins.
#[derive(Debug, Clone, PartialEq)]
pub enum Call {
    /// Make an offer to the server's relay, to send one voice and receive
    /// this many. Their packets name who is speaking.
    Relay { voices: usize },
    /// Make an offer to the server's relay for what people share. It sends the
    /// full video, the small one and the sound for each of two places, and
    /// receives four times a video and a sound, whose packets name the share.
    Shares,
    /// Make an offer to another participant.
    Offer,
    /// Answer another participant's offer.
    Answer(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Chat {
    /// The URL of the server.
    pub server: String,
    pub channel: String,
    pub entry: Entry,
    /// Whether this is older than everything else in the channel, and goes
    /// before it, rather than new.
    pub earlier: bool,
}

/// What must not be shown any more.
#[derive(Debug, Clone, PartialEq)]
pub enum Erase {
    Message {
        /// The URL of the server.
        server: String,
        channel: String,
        number: u64,
    },
    /// Everything from this user, wherever it is.
    Author([u8; 32]),
    /// Everything in a channel that the user may no longer enter.
    Channel {
        /// The URL of the server.
        server: String,
        channel: String,
    },
}

impl Erase {
    /// Whether this is about an entry in the history of a channel.
    pub fn covers(&self, server: &str, channel: &str, entry: &Entry) -> bool {
        if let Self::Channel {
            server: at,
            channel: gone,
        } = self
        {
            return (server, channel) == (at, gone);
        }
        let Entry::Message { number, user, .. } = entry else {
            return false;
        };
        match self {
            Self::Message {
                server: at,
                channel: within,
                number: erased,
            } => (server, channel, number) == (at, within, erased),
            Self::Author(author) => user == author,
            Self::Channel { .. } => false,
        }
    }
}

/// A change of the chat history, or something else to tell, for whoever shows
/// it.
#[derive(Debug, Clone, PartialEq)]
pub enum Talk {
    Chat(Chat),
    Erase(Erase),
    /// See [`Output::Alert`].
    Alert(Alert),
    /// See [`Output::Calm`].
    Calm(String),
    /// See [`Output::File`].
    File(Loaded),
}

/// Something that everyone in a channel shares, or everyone on the server.
#[derive(Debug, Clone, PartialEq)]
pub struct Object {
    /// The channel it belongs to.
    pub scope: String,
    pub name: String,
    pub value: Vec<u8>,
    /// How long ago it got this value.
    pub age: Duration,
    /// Whether the user may change it.
    pub writable: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Entry {
    Message {
        name: String,
        text: String,
        timestamp_ms: i64,
        /// The user's handle, if someone else mentions them here.
        mentions: Option<String>,
        /// Its place in what the channel keeps. Zero if it does not keep this.
        number: u64,
        /// Who wrote it, as in [`Member::user`].
        user: [u8; 32],
        /// Whether this is a call that nobody answered. The text says so too.
        missed_call: bool,
        files: Vec<Attachment>,
    },
    Notice(String),
}

impl Entry {
    /// Whether this is about a call that nobody answered.
    pub fn is_missed_call(&self) -> bool {
        matches!(
            self,
            Self::Message {
                missed_call: true,
                ..
            }
        )
    }

    /// Whether this can go under the same heading as the entry before it.
    pub fn continues(&self, previous: &Entry) -> bool {
        match (previous, self) {
            (
                Self::Message {
                    name: author,
                    timestamp_ms: then,
                    ..
                },
                Self::Message {
                    name, timestamp_ms, ..
                },
            ) => author == name && timestamp_ms - then < GROUP_MS,
            _ => false,
        }
    }
}

/// Which of the people somewhere goes by which name.
struct Names(HashMap<String, BTreeSet<[u8; 32]>>);

impl Names {
    /// From everyone's alias and key. Someone may be there more than once.
    fn new<'a>(people: impl Iterator<Item = (&'a str, &'a [u8; 32])>) -> Self {
        let mut owners = HashMap::<_, BTreeSet<_>>::new();
        for (alias, key) in people {
            let name = Self::plain(alias, key).to_lowercase();
            owners.entry(name).or_default().insert(*key);
        }
        Self(owners)
    }

    fn show(&self, alias: &str, key: &[u8; 32]) -> String {
        let name = Self::plain(alias, key);
        if alias.is_empty() || self.0[&name.to_lowercase()].len() == 1 {
            name
        } else {
            format!("{name}#{}", identity::name(key))
        }
    }

    fn plain(alias: &str, key: &[u8; 32]) -> String {
        match alias {
            "" => identity::name(key),
            alias => alias.to_string(),
        }
    }
}

fn is_agent(handle: &str) -> bool {
    handle.contains('/')
}

/// Agents go by their handle, for which the server vouches.
fn shown_alias(alias: &str, handle: &str) -> String {
    match is_agent(handle) {
        // Longer than an alias may be.
        true => {
            let plain = |c: &char| c.is_ascii_graphic();
            handle.chars().filter(plain).take(100).collect()
        }
        false => clean_alias(alias),
    }
}

/// Which of a channel's kept messages the user has seen, by number.
#[derive(Default)]
pub(crate) struct Past {
    first: u64,
    last: u64,
    /// Whether there are some before the first.
    more: bool,
    /// The last known limit of the channel.
    limit: Option<Limit>,
}

/// A request for messages that a channel has kept.
struct Ask {
    want: Want,
    /// The number of the request.
    id: u64,
    /// The tick at which to ask again, if it failed.
    retry: Option<u64>,
    /// New messages that have to wait for those before them.
    held: Vec<pb::TextEvent>,
}

#[derive(Clone, Copy, PartialEq)]
enum Want {
    /// On the first visit.
    Latest,
    /// What was said while the user was away.
    Missed,
    Earlier,
}

pub struct Session {
    identity: Identity,
    /// The server this is connected to, as logins name it.
    address: String,
    /// The server that passes everything on, if one does.
    gateway: String,
    pass: Vec<u8>,
    grant: Option<Grant>,
    sender: Option<letters::Sender>,
    waiting: Option<letters::Waiting>,
    unconfirmed: BTreeMap<u64, u64>,
    send_problem: Option<String>,
    voice_id: u32,
    room: voice_keys::Room,
    /// The service with the accounts of this server's users, if any.
    accounts: String,
    /// From a server that waits for a pass from there.
    challenge: Option<Vec<u8>>,
    pass_expired: bool,
    /// Who the server takes the user for.
    user: [u8; 32],
    /// The alias that the user chose.
    chosen: String,
    /// The name of their account, for as long as they choose none.
    account: String,
    /// Lets the user in if the server does not know them yet.
    invite: String,
    /// Whether they accept what the preview of that invite says.
    accepts: bool,
    /// The channel of an invite that was just accepted.
    entering: Option<String>,
    /// The number of the request to enter the channel.
    entry: u64,
    /// Whether to keep the list of members up to date.
    watching: bool,
    /// The channel whose access to keep up to date.
    watched: Option<String>,
    /// Whether this conversation is open to the user, as far as they know, and
    /// the number of the request that said so.
    consented: Option<u64>,
    /// Requests whose refusal the user has to see wherever they look.
    managed: BTreeSet<u64>,
    /// The tick at which to get the next consent. `None` while that happens.
    consent_due: Option<u64>,
    /// What waits for the first one, since this tick.
    unsent: (u64, Vec<pb::Letter>),
    files: Transfers,
    shares: voice_keys::Shares,
    /// Whom the server knows not to be contacts any more.
    ended: BTreeSet<[u8; 32]>,
    /// The last question about contacts before each of them was seen in a
    /// conversation. Its answer may be from before they were accepted.
    met: HashMap<[u8; 32], u64>,
    /// The tick at which the tip goes away.
    tip_until: u64,
    /// Whether to show what was said before the user came.
    remembers: bool,
    /// By channel.
    pasts: HashMap<String, Past>,
    ask: Option<Ask>,
    /// With whom the user wants to talk in private, until the server says where.
    wanted: Option<BTreeSet<String>>,
    /// Where that is.
    opened: Option<String>,
    /// Whom the server says that the user has blocked, if it remembers that.
    listed_blocks: Option<BTreeMap<[u8; 32], String>>,
    news: news::News,
    /// The user's conversations with nobody but them.
    hidden: BTreeMap<String, Direct>,
    /// The number of the last report, until the server has taken it.
    report: Option<u64>,
    /// How loud others should play the user, from 0 to 1.
    volume: f32,
    /// Present for proximity voice; otherwise everyone is at full volume.
    hearing: Option<Hearing>,
    /// Whether others may learn the user's IP address.
    direct_allowed: bool,
    /// How many voices the server relays at once. Zero if it has no relay.
    relayed_voices: usize,
    state: State,
    ice_servers: Vec<pb::IceServer>,
    outputs: VecDeque<Output>,
    pose: Option<Pose>,
    on_phone: bool,
    /// With whether they were on the phone.
    sent_pose: Option<(Pose, bool)>,
    ticks: u64,
    last_id: u64,
    backoff: Duration,
}

impl Session {
    pub fn new(identity: Identity, hearing: Option<Hearing>) -> Self {
        let state = State {
            server: String::new(),
            status: Status::Connecting,
            needs_invite: false,
            id: String::new(),
            name: identity::name(&identity.public_key()),
            alias: String::new(),
            handle: String::new(),
            mentioned: BTreeSet::new(),
            writers: BTreeSet::new(),
            directs: BTreeMap::new(),
            has_directs: false,
            user: identity.public_key(),
            is_owner: false,
            accounts: String::new(),
            blocked: BTreeMap::new(),
            can_invite: false,
            can_create_channel: false,
            can_manage: false,
            channels_ready: false,
            home_denied: false,
            is_guest: false,
            discoverable: false,
            channels: Vec::new(),
            preview: None,
            access: None,
            found: None,
            contacts: Contacts::default(),
            closed: None,
            tip: None,
            invite: None,
            roster: None,
            made: Vec::new(),
            channel: String::new(),
            keep: None,
            earlier: Earlier::Nothing,
            file_limit: 0,
            can_share: false,
            shares: Vec::new(),
            video: None,
            sending: Vec::new(),
            rules: None,
            in_voice: false,
            muted: false,
            calling: BTreeSet::new(),
            ringing: Vec::new(),
            silenced: BTreeSet::new(),
            speaking: false,
            captioning: false,
            caption_problem: None,
            remark: None,
            audio: String::new(),
            relay: None,
            members: BTreeMap::new(),
        };
        Self {
            address: String::new(),
            gateway: String::new(),
            pass: Vec::new(),
            grant: None,
            sender: None,
            waiting: None,
            unconfirmed: BTreeMap::new(),
            send_problem: None,
            voice_id: 0,
            room: Default::default(),
            accounts: String::new(),
            challenge: None,
            pass_expired: false,
            user: identity.public_key(),
            chosen: String::new(),
            account: String::new(),
            invite: String::new(),
            accepts: false,
            entering: None,
            entry: 0,
            watching: false,
            watched: None,
            consented: None,
            managed: BTreeSet::new(),
            consent_due: Some(0),
            unsent: (0, Vec::new()),
            files: Transfers::default(),
            shares: voice_keys::Shares::default(),
            ended: BTreeSet::new(),
            met: HashMap::new(),
            tip_until: 0,
            remembers: true,
            pasts: HashMap::new(),
            ask: None,
            wanted: None,
            opened: None,
            listed_blocks: None,
            news: Default::default(),
            hidden: BTreeMap::new(),
            report: None,
            volume: 1.0,
            hearing,
            direct_allowed: false,
            relayed_voices: 0,
            state,
            ice_servers: Vec::new(),
            outputs: VecDeque::new(),
            pose: None,
            on_phone: false,
            sent_pose: None,
            ticks: 0,
            last_id: 0,
            backoff: MIN_BACKOFF,
            identity,
        }
    }

    pub fn state(&self) -> &State {
        &self.state
    }

    /// The next thing to do. Drain this after every other call.
    pub fn poll(&mut self) -> Option<Output> {
        self.outputs.pop_front()
    }

    pub fn ice_servers(&self) -> &[pb::IceServer] {
        &self.ice_servers
    }

    /// Links to send the user's voice over. Direct ones to people out of
    /// earshot are left out: distance fades both directions alike.
    pub fn listeners(&self) -> Vec<u64> {
        match self.state.relay {
            Some(relay) => vec![relay.id],
            None => {
                let audible = self.gains().filter(|(_, gains)| *gains != Gains::SILENT);
                audible.map(|(source, _)| source).collect()
            }
        }
    }

    /// How loud everyone's voice should play, and what they share. Both are
    /// known by the number that the relay marks them with, or else voices by
    /// their link's.
    pub fn gains(&self) -> impl Iterator<Item = (u64, Gains)> {
        let members = self.state.members.values();
        let voices = members.filter_map(|it| Some((self.source(it)?, self.gains_of(it))));
        let shares = self.state.shown();
        let shares = shares.filter(|(share, _)| share.watching == Some(ShareSize::Full));
        voices.chain(shares.map(|(share, sharer)| (share.number.into(), self.gains_of(sharer))))
    }

    fn gains_of(&self, member: &Member) -> Gains {
        let gains = match (&self.hearing, &self.pose, &member.pose) {
            _ if member.blocked => Gains::SILENT,
            (None, ..) => Gains::FULL,
            (Some(hearing), Some(own), Some(other)) => hearing.gains(own, other.position),
            _ => Gains::SILENT,
        };
        gains * member.volume.unwrap_or(1.0)
    }
}

/// What the user wants. Kept across reconnects.
impl Session {
    /// Whether to use voice on servers without a relay. There, everyone in
    /// voice can see each other's IP address.
    pub fn allow_direct_voice(&mut self, allowed: bool) {
        self.direct_allowed = allowed;
        if !allowed && self.is_exposed() {
            self.set_voice(false);
        }
    }

    /// Looks at this channel, or at none if it is empty. That ends voice in the
    /// one before, so that nobody in the next learns who reads along.
    pub fn join(&mut self, channel: &str) {
        if self.state.channel == channel {
            return;
        }
        if self.state.in_voice && !self.state.channel.is_empty() {
            let title = self.state.title();
            self.set_voice(false);
            if !channel.is_empty() {
                self.notice(&format!("you left voice in #{title}"));
            }
        }
        let scope = std::mem::replace(&mut self.state.channel, channel.into());
        if self.state.is_online() {
            self.clear_members();
            if !scope.is_empty() {
                let kinds = Vec::new();
                self.send(Body::Unsubscribe(pb::Unsubscribe { scope, kinds }));
            }
            self.enter_channel();
        }
    }

    pub fn say(&mut self, text: &str) {
        if !self.state.is_online() {
            return self.notice("not sent: no connection");
        }
        let scope = self.state.channel.clone();
        let letter = pb::Letter {
            text: text.into(),
            ..Default::default()
        };
        self.publish(scope, letter);
    }

    /// Sends a message to the channel once its files are there. Goes on with
    /// that after a lost connection.
    pub fn send_files(&mut self, text: &str, files: Vec<NewFile>) {
        if files.is_empty() {
            return self.say(text);
        }
        if self.state.channel.is_empty() {
            return;
        }
        if text.len() > pb::MAX_TEXT_BYTES {
            return self.notice("not sent: check the length of the message");
        }
        let scope = self.state.channel.clone();
        match files::prepare(files, self.state.file_limit) {
            Ok(prepared) => self.files.send(&scope, text, prepared),
            Err(why) => self.notice(&format!("not sent: {why}")),
        }
        self.follow_files();
    }

    pub(crate) fn cancel_sending(&mut self, id: u64) {
        self.files.cancel(id);
        self.follow_files();
    }

    pub(crate) fn load_file(&mut self, from: &Attachment, file: &StoredFile) {
        self.files.load(from, file);
        self.follow_files();
    }

    pub(crate) fn cancel_file(&mut self, id: &files::FileId) {
        self.files.cancel_load(id);
        self.follow_files();
    }

    /// Sends what is next, and deals with what has happened.
    fn follow_files(&mut self) {
        loop {
            while self.state.is_online()
                && let Some(body) = self.files.next(self.last_id + 1)
            {
                self.send(body);
            }
            let Some(event) = self.files.poll() else {
                break;
            };
            match event {
                files::Event::Ready(parcel) => {
                    let (text, files) = (parcel.text, parcel.files);
                    self.publish(parcel.scope, pb::Letter { text, files });
                }
                files::Event::Failed(why) => self.delivery_failed(&why),
                files::Event::Loaded(loaded) => self.outputs.push_back(Output::File(loaded)),
            }
        }
        let sending = self.files.sending();
        if self.state.sending != sending {
            self.state.sending = sending;
        }
    }

    fn publish(&mut self, scope: String, letter: pb::Letter) {
        if scope.is_empty() {
            return;
        }
        if is_direct(&scope) {
            // Everything else about it is only known in there.
            if scope != self.state.channel {
                return self.delivery_failed("you left the conversation");
            }
            if let Some(why) = &self.state.closed {
                return self.notice(&format!("not sent: {why}"));
            }
            if self.needs_consent().is_some() && self.consented.is_none() {
                let (since, unsent) = &mut self.unsent;
                if unsent.is_empty() {
                    *since = self.ticks;
                }
                if unsent.len() < 32 {
                    unsent.push(letter);
                } else {
                    self.notice("not sent: still waiting for the account service");
                }
                return;
            }
            let direct = self.state.directs.get(&scope);
            match direct.and_then(|it| it.audience(&scope, &self.user, &self.state.handle)) {
                Some(Audience::People(people)) => return self.private(letter, people),
                Some(Audience::Agents(_)) => {}
                None => return self.notice("not sent: cannot verify this conversation"),
            }
        }
        let private = is_direct(&scope);
        self.send(Body::TextPublish(pb::TextPublish {
            scope,
            text: letter.text,
            files: letter.files,
        }));
        if private {
            self.unconfirmed.insert(self.last_id, self.ticks);
        }
    }

    fn private(&mut self, letter: pb::Letter, people: letters::People) {
        let is_empty = letter.text.trim().is_empty() && letter.files.is_empty();
        if is_empty || letter.text.len() > pb::MAX_TEXT_BYTES {
            return self.notice("not sent: check the length of the message");
        }
        let Some(grant) = &self.grant else {
            return self.notice("not sent: sign in to encrypt private messages");
        };
        let scope = &self.state.channel;
        if self.state.keep.is_some_and(|keep| keep.settled)
            && let Some(sender) = &mut self.sender
            && sender.current(scope, &self.address, grant, &people)
        {
            return self.send_letter(&letter);
        }
        if let Some(waiting) = &mut self.waiting {
            if waiting.messages.len() < 32 && waiting.scope == *scope && waiting.people == people {
                waiting.messages.push(letter);
            } else {
                self.notice("not sent: still waiting for encryption keys");
            }
            return;
        }
        let claim = people.keys().copied().collect::<Vec<_>>();
        let Some(request) = self.identity.request(grant, &self.user, &claim) else {
            return self.notice("not sent: cannot request encryption keys");
        };
        let id = request.nonce.as_ref().try_into().expect("32 bytes");
        self.waiting = Some(letters::Waiting {
            scope: scope.clone(),
            people,
            messages: vec![letter],
            id,
            started: self.ticks,
            request: Some(request.encode_to_vec()),
            limit: None,
        });
        self.request_keys();
    }

    // Never use a temporary key for a message that the server will keep.
    fn request_keys(&mut self) {
        let Some(keep) = self.state.keep.filter(|keep| keep.settled) else {
            return;
        };
        let Some(waiting) = &mut self.waiting else {
            return;
        };
        waiting.limit = Some(keep.limit);
        let Some(request) = waiting.request.take() else {
            return;
        };
        self.outputs.push_back(Output::Keys {
            accounts: self.accounts.clone(),
            id: waiting.id,
            request,
        });
    }

    fn send_letter(&mut self, content: &pb::Letter) {
        if let Some(sender) = &mut self.sender
            && let Some(letter) = sender.encrypt(&self.identity, &self.address, content)
        {
            self.send(Body::SealedText(letter));
            self.unconfirmed.insert(self.last_id, self.ticks);
        } else {
            self.delivery_failed("not sent: could not encrypt the message");
        }
    }

    pub(crate) fn sending(&self) -> bool {
        self.waiting.is_some()
            || !self.unconfirmed.is_empty()
            || !self.unsent.1.is_empty()
            || self.files.is_sending()
    }

    /// The accounts in this conversation, if they have to accept each other.
    fn needs_consent(&self) -> Option<Vec<[u8; 32]>> {
        if self.accounts.is_empty() {
            return None;
        }
        let direct = self.state.directs.get(&self.state.channel)?;
        let accounts: BTreeSet<_> = direct.participants.iter().map(|it| it.0).collect();
        (accounts.len() > 1).then(|| accounts.into_iter().collect())
    }

    /// For whom and for which server to get a consent now. Answer with
    /// [`Self::got_consent`].
    pub(crate) fn ask_consent(&mut self) -> Option<(Vec<[u8; 32]>, String)> {
        if !self.state.is_online() || self.consent_due.is_none_or(|due| due > self.ticks) {
            return None;
        }
        let accounts = self.needs_consent()?;
        self.consent_due = None;
        Some((accounts, self.address.clone()))
    }

    pub(crate) fn got_consent(&mut self, consent: Result<Vec<u8>, String>) {
        self.consent_due = Some(self.ticks + CONSENT_RETRY);
        if !self.state.is_online() {
            return;
        }
        match consent {
            Ok(consent) => {
                self.consent_due = Some(self.ticks + CONSENT_RENEWAL);
                self.send(Body::DirectConsent(pb::DirectConsent {
                    scope: self.state.channel.clone(),
                    consent: consent.into(),
                }));
                self.state.closed = None;
                if self.consented.replace(self.last_id).is_some() {
                    return;
                }
                if self.state.in_voice {
                    self.publish_voice();
                }
                for letter in std::mem::take(&mut self.unsent.1) {
                    self.publish(self.state.channel.clone(), letter);
                }
            }
            // It lasts longer than one failure.
            Err(why) if self.consented.is_none() => self.close_direct(&why),
            Err(_) => {}
        }
    }

    /// Lets the user only read here from now on.
    fn close_direct(&mut self, why: &str) {
        self.consented = None;
        self.state.closed = Some(why.into());
        self.set_voice(false);
        if !std::mem::take(&mut self.unsent.1).is_empty() {
            self.delivery_failed(&format!("not sent: {why}"));
        }
    }

    /// Shows the user's contacts, and does what follows from them.
    pub(crate) fn set_contacts(&mut self, contacts: &Contacts) {
        if self.state.contacts == *contacts {
            return;
        }
        self.state.contacts.clone_from(contacts);
        if !contacts.known {
            return;
        }
        let Some(accounts) = self.needs_consent() else {
            return;
        };
        let is_known =
            |id: &&[u8; 32]| **id == self.user || contacts.relation(id) == Relation::Contact;
        if let Some(stranger) = accounts.iter().find(|id| !is_known(id)) {
            let direct = &self.state.directs[&self.state.channel];
            let mut names = direct.participants.iter();
            let name = names.find(|(id, _)| id == stranger);
            let name = name.map_or("", |(_, it)| it.split('/').next().unwrap_or_default());
            let why = format!("you and @{name} have to accept each other as contacts first");
            self.close_direct(&why);
        } else if self.state.closed.is_some() && self.consent_due.is_some() {
            self.consent_due = Some(0);
        }
    }

    /// Tells the server who of those in conversations is no contact any more,
    /// even if that ended elsewhere. `asked` and `answered` number the latest
    /// questions about contacts. Returns whether to ask again for this.
    pub(crate) fn end_strangers(&mut self, asked: u64, answered: u64) -> bool {
        if !self.state.is_online() || !self.state.contacts.known {
            return false;
        }
        let directs = self.state.directs.values().chain(self.hidden.values());
        let people: BTreeSet<_> = directs
            .flat_map(|it| &it.participants)
            .map(|it| it.0)
            .collect();
        let contacts = &self.state.contacts;
        let is_contact = |id: &[u8; 32]| contacts.relation(id) == Relation::Contact;
        self.ended.retain(|id| !is_contact(id));
        let strangers = people.into_iter();
        let strangers = strangers.filter(|id| *id != self.user && !is_contact(id));
        let new: Vec<_> = strangers.filter(|id| !self.ended.contains(id)).collect();
        let mut unsure = false;
        for user in new {
            let met = *self.met.entry(user).or_insert_with(|| {
                unsure = true;
                asked
            });
            if answered <= met {
                continue;
            }
            self.ended.insert(user);
            let user = user.to_vec().into();
            self.send(Body::ContactEnd(pb::ContactEnd { user }));
        }
        unsure
    }

    fn delivery_failed(&mut self, why: &str) {
        self.send_problem = Some(why.into());
        self.notice(why);
    }

    pub(crate) fn take_send_problem(&mut self) -> Option<String> {
        self.send_problem.take()
    }

    pub(crate) fn got_keys(&mut self, id: &[u8; 32], answer: Option<&[u8]>) {
        let Some(waiting) = self.waiting.take_if(|it| &it.id == id) else {
            return;
        };
        self.sender = answer.and_then(|answer| {
            if waiting.scope != self.state.channel || !self.state.is_online() {
                return None;
            }
            letters::Sender::start(
                &self.identity,
                &self.address,
                self.grant.as_ref()?,
                &waiting,
                answer,
            )
        });
        if self.sender.is_none() {
            return self.delivery_failed("not sent: could not get keys for everyone. Ask them to sign in on an updated device.");
        }
        for message in waiting.messages {
            self.send_letter(&message);
        }
    }

    /// Has the channel keep messages for this long, for owners.
    pub fn set_keep(&mut self, limit: Limit) {
        if self.state.is_online() && self.state.keep.is_some_and(|it| it.writable && it.settled) {
            let seconds = match limit {
                Limit::Seconds(seconds) => seconds,
                Limit::Nothing | Limit::Forever => 0,
            };
            self.send(Body::KeepPublish(pb::KeepPublish {
                scope: self.state.channel.clone(),
                keep: limit != Limit::Nothing,
                seconds,
            }));
        }
    }

    /// Gets more messages from before, if [`State::earlier`] says that there
    /// are any.
    pub fn load_earlier(&mut self) {
        if self.state.earlier == Earlier::More && self.ask.is_none() {
            self.ask(Want::Earlier, Vec::new());
        }
    }

    /// Asks for the private conversation with these people, by handle. See
    /// [`Self::take_opened`].
    pub(crate) fn open_direct(&mut self, people: &[String], consent: Vec<u8>) {
        if !self.state.is_online() {
            return;
        }
        let bare = |it: &String| it.trim().trim_start_matches('@').to_string();
        let people: Vec<_> = people
            .iter()
            .map(bare)
            .filter(|it| !it.is_empty())
            .collect();
        if !people.is_empty() {
            self.wanted = Some(people.iter().map(|it| it.to_lowercase()).collect());
            let consent = consent.into();
            self.send(Body::DirectOpen(pb::DirectOpen { people, consent }));
        }
    }

    /// The scope of the conversation that the user asked for, once.
    pub(crate) fn take_opened(&mut self) -> Option<String> {
        self.opened.take()
    }

    pub(crate) fn cancel_open_direct(&mut self) {
        self.wanted = None;
        self.opened = None;
    }

    pub(crate) fn clear_mention(&mut self, channel: &str) {
        self.state.mentioned.remove(channel);
    }

    /// Notes that the user sees the latest of a conversation. `tell` lets the
    /// server know.
    pub(crate) fn read_direct(&mut self, scope: &str, tell: bool) {
        let online = self.state.is_online();
        let Some(direct) = self.state.directs.get_mut(scope) else {
            return;
        };
        direct.fresh = false;
        if tell && online && direct.newest > direct.read {
            direct.read = direct.newest;
            let number = direct.newest;
            let scope = scope.into();
            self.send(Body::DirectRead(pb::DirectRead { scope, number }));
        }
    }

    /// Names a conversation before the server does.
    pub(crate) fn know_direct(&mut self, scope: &str, direct: Option<&Direct>) {
        let direct = direct.map(|direct| (scope.into(), direct.clone()));
        self.state.directs.extend(direct);
    }

    pub(crate) fn take_past(&mut self) -> Past {
        self.pasts.remove(&self.state.channel).unwrap_or_default()
    }

    /// Goes on from what the user has seen of this channel.
    pub(crate) fn resume(&mut self, channel: &str, past: Past) {
        self.pasts.insert(channel.into(), past);
    }

    fn add_direct(&mut self, direct: pb::Direct) {
        if !is_direct(&direct.scope) {
            return;
        }
        let own = self.state.handle.to_lowercase();
        let participants = direct
            .people
            .iter()
            .map(|it| Some((it.user.as_ref().try_into().ok()?, it.handle.clone())))
            .collect::<Option<Vec<_>>>()
            .unwrap_or_default();
        let people = direct.people.into_iter().map(|it| it.handle);
        let clean = |it: String| {
            it.chars()
                .filter(char::is_ascii_graphic)
                .take(100)
                .collect()
        };
        let people = people
            .map(clean)
            .filter(|it: &String| it.to_lowercase() != own);
        let people: Vec<String> = people.collect();
        let known = self.state.directs.remove(&direct.scope).unwrap_or_default();
        let these: BTreeSet<_> = people.iter().map(|it| it.to_lowercase()).collect();
        let mut wanted = self.wanted.clone().unwrap_or_default();
        wanted.remove(&own);
        if !wanted.is_empty() && wanted == these {
            self.wanted = None;
            self.opened = Some(direct.scope.clone());
        }
        let direct_now = Direct {
            people,
            participants,
            newest: direct.newest.max(known.newest),
            read: direct.read.max(known.read),
            ..known
        };
        self.state.directs.insert(direct.scope, direct_now);
        self.hide_directs();
    }

    /// Leaves out conversations with nobody but blocked people.
    fn hide_directs(&mut self) {
        let mut directs = std::mem::take(&mut self.state.directs);
        directs.append(&mut self.hidden);
        let names = self.state.blocked.values().map(|it| it.to_lowercase());
        let names: BTreeSet<_> = names.collect();
        let is_blocked = |handle: &String| {
            let handle = handle.to_lowercase();
            names.contains(handle.split('/').next().unwrap_or_default())
        };
        let channel = &self.state.channel;
        (self.hidden, self.state.directs) = directs.into_iter().partition(|(scope, direct)| {
            let alone = !direct.people.is_empty() && direct.people.iter().all(is_blocked);
            alone && scope != channel
        });
    }

    pub(crate) fn listed_blocks(&self) -> Option<&BTreeMap<[u8; 32], String>> {
        self.listed_blocks.as_ref()
    }

    /// Has the server remember this, if it can.
    pub(crate) fn block(&mut self, user: [u8; 32], blocked: bool) {
        if self.state.is_online() && self.listed_blocks.is_some() {
            let user = user.to_vec().into();
            self.send(Body::Block(pb::Block { user, blocked }));
        }
    }

    /// Hides these people, and nobody else.
    pub(crate) fn set_blocked(&mut self, blocked: &BTreeMap<[u8; 32], String>) {
        if self.state.blocked == *blocked {
            return;
        }
        self.state.blocked.clone_from(blocked);
        for member in self.state.members.values_mut() {
            member.blocked = blocked.contains_key(&member.user);
            if member.blocked {
                member.remark = None;
            }
        }
        self.hide_directs();
        // They would go on seeing the user as someone who watches.
        let members = &self.state.members;
        let shares = self.state.shares.iter().filter(|it| {
            let sharer = members.get(&it.sharer);
            it.watching.is_some() && sharer.is_some_and(|it| it.blocked)
        });
        let hidden: Vec<_> = shares.map(|it| it.number).collect();
        for number in hidden {
            self.watch(number, None);
        }
    }

    fn is_blocked(&self, user: &[u8]) -> bool {
        let user = <[u8; 32]>::try_from(user);
        user.is_ok_and(|user| self.state.blocked.contains_key(&user))
    }

    /// Erases a message that the channel keeps.
    pub(crate) fn erase(&mut self, number: u64) {
        let scope = self.state.channel.clone();
        self.send(Body::TextErase(pb::TextErase { scope, number }));
    }

    /// Tells the server's owners about someone here, and what they said, if
    /// that is the matter.
    pub(crate) fn report(
        &mut self,
        user: [u8; 32],
        number: u64,
        text: &str,
        files: &[Attachment],
        reason: &str,
    ) {
        self.send(Body::Report(pb::Report {
            scope: self.state.channel.clone(),
            number,
            user: user.to_vec().into(),
            text: text.into(),
            reason: reason.into(),
            files: files.iter().map(Attachment::write).collect(),
        }));
        self.report = Some(self.last_id);
    }

    /// Notes a message in a conversation, whether or not it is shown.
    fn note_direct(&mut self, event: &pb::TextEvent) {
        if event.erased || self.is_blocked(&event.user) {
            return;
        }
        let own = event.handle == self.state.handle;
        let Some(direct) = self.state.directs.get_mut(&event.scope) else {
            return;
        };
        direct.newest = direct.newest.max(event.number);
        direct.fresh |= event.number == 0 && !own;
        if !own && (event.number == 0 || event.number > direct.read) {
            self.alert_message(event);
        }
    }

    /// For places where nobody reads the chat.
    pub(crate) fn forget_past(&mut self) {
        self.remembers = false;
    }

    pub(crate) fn set_captions(&mut self, on: bool) {
        if self.state.captioning != on {
            self.room.restart_distribution();
        }
        self.state.captioning = on;
        self.state.caption_problem = None;
    }

    pub(crate) fn set_caption_problem(&mut self, problem: Option<&str>) {
        self.state.caption_problem = problem.map(Into::into);
    }

    /// See [`crate::Client::utter`].
    pub(crate) fn utter(&mut self, id: u64, text: &str, spoken: bool) {
        if self.state.is_online() && !text.is_empty() {
            self.note(id, text, spoken);
            let caption = if spoken {
                self.rotate_media();
                let Some(caption) = self.encrypt_caption(id, text) else {
                    return;
                };
                Some(caption)
            } else {
                None
            };
            self.send(Body::UtterancePublish(pb::UtterancePublish {
                scope: self.state.channel.clone(),
                utterance_id: id,
                text: if spoken { String::new() } else { text.into() },
                caption,
                spoken,
            }));
        }
    }

    /// Shows the user what they said, without telling anyone.
    pub(crate) fn note(&mut self, id: u64, text: &str, spoken: bool) {
        self.state.remark = Some(self.remark(id, text, spoken, false));
    }

    /// Takes over what members of both sessions say only in the other.
    pub(crate) fn take_over(&mut self, other: &Self) {
        for theirs in other.state.members.values() {
            let mut members = self.state.members.values_mut();
            let Some(member) = members.find(|it| it.user == theirs.user) else {
                continue;
            };
            if member.volume == Some(0.0) {
                member.speaking |= theirs.speaking;
            }
            let known = member.remark.as_ref().map(|remark| remark.id);
            if let Some(remark) = &theirs.remark
                && known.is_none_or(|known| known < remark.id)
            {
                let left = remark.until.saturating_sub(other.ticks);
                let until = self.ticks + left;
                member.remark = Some(Remark {
                    until,
                    ..remark.clone()
                });
            }
        }
    }

    pub(crate) fn set_volume(&mut self, volume: f32) {
        self.volume = volume;
        if self.state.in_voice {
            self.publish_voice();
        }
    }

    pub(crate) fn set_object(&mut self, scope: &str, name: &str, value: Vec<u8>) {
        if self.state.is_online() {
            self.send(Body::ObjectPublish(pb::ObjectPublish {
                scope: scope.into(),
                name: name.into(),
                value: value.into(),
            }));
        }
    }

    pub fn set_voice(&mut self, in_voice: bool) {
        if self.state.in_voice == in_voice {
            return;
        }
        if in_voice && self.is_exposed() {
            return self.explain_exposure();
        }
        if in_voice && (self.state.closed.is_some() || self.state.channel.is_empty()) {
            return;
        }
        self.state.in_voice = in_voice;
        if in_voice {
            self.room.restart_distribution();
            self.publish_voice();
            for peer in self.peers() {
                self.offer(&peer);
            }
        } else {
            self.leave_audio();
            self.leave_shares();
            self.stop_calling();
            self.state.speaking = false;
            self.state.audio.clear();
            self.close_relay();
            for peer in self.peers() {
                self.close(&peer);
            }
            if self.state.is_online() {
                let stream_id = STREAM_ID.into();
                self.send(Body::VoiceStop(pb::VoiceStop { stream_id }));
            }
        }
    }

    pub fn set_muted(&mut self, muted: bool) {
        let before = std::mem::replace(&mut self.state.muted, muted);
        if self.state.in_voice && before != muted {
            self.publish_voice();
        }
    }

    /// Shows the server a pass from the service it trusts. Set the first one
    /// before connecting, and a new one before each expires.
    pub fn set_pass(&mut self, pass: Vec<u8>) {
        self.pass = pass;
        self.show_pass(self.pass.clone());
    }

    fn show_pass(&mut self, pass: Vec<u8>) {
        if self.state.is_online() {
            let pass = pass.into();
            self.send(Body::PassRenewal(pb::PassRenewal { pass }));
        }
    }

    /// The service whose pass would let the login go on.
    pub(crate) fn awaits_pass(&self) -> Option<&str> {
        self.challenge.as_ref().map(|_| self.accounts.as_str())
    }

    /// The service whose passes keep this connection going.
    pub(crate) fn uses_accounts(&self) -> Option<&str> {
        let needed = self.state.is_online() && !self.accounts.is_empty() && self.pass.is_empty();
        needed.then_some(&self.accounts)
    }

    pub(crate) fn take_expired_pass(&mut self) -> Option<String> {
        std::mem::take(&mut self.pass_expired).then(|| self.accounts.clone())
    }

    pub(crate) fn needs_pass_from(&self, accounts: &str) -> bool {
        !accounts.is_empty() && self.accounts == accounts && self.pass.is_empty()
    }

    /// A pass from the service at `accounts`, or why there is none.
    pub(crate) fn got_pass(&mut self, accounts: &str, grant: &Result<Grant, PassProblem>) {
        if self.accounts != accounts {
            return;
        }
        if self.needs_pass_from(accounts)
            && matches!(grant, Err(PassProblem::SignedOut | PassProblem::Blocked))
        {
            self.challenge = None;
            self.state.status = if matches!(grant, Err(PassProblem::Blocked)) {
                Status::Refused("this account is blocked".into())
            } else {
                Status::SignIn(accounts.into())
            };
            self.set_voice(false);
            self.grant = None;
            return;
        }
        if let Ok(grant) = grant
            && accounts::is_for(&grant.pass, &self.address)
        {
            self.grant = Some(grant.clone());
        }
        if self.uses_accounts().is_some() {
            if let Ok(grant) = grant
                && accounts::is_for(&grant.pass, &self.address)
            {
                self.show_pass(grant.pass.clone());
                if !self.state.handle.is_empty()
                    && self.state.handle != grant.name
                    && pb::is_name(&grant.name)
                {
                    self.state.handle.clone_from(&grant.name);
                    self.sender = None;
                    self.room.restart_distribution();
                }
                self.advertise_key();
                self.account = clean_alias(&grant.name);
                self.apply_alias();
            }
            return;
        }
        let Some(challenge) = self.challenge.take() else {
            return;
        };
        self.state.status = match grant {
            Ok(grant) if accounts::is_for(&grant.pass, &self.address) => {
                self.state.status = Status::Connecting;
                self.account = clean_alias(&grant.name);
                self.apply_alias();
                return self.log_in(&challenge, grant.pass.clone());
            }
            Ok(_) => Status::Refused(format!("{accounts} has no passes for it")),
            Err(PassProblem::SignedOut) => Status::SignIn(accounts.into()),
            Err(PassProblem::Blocked) => Status::Refused("this account is blocked".into()),
            Err(PassProblem::Failed(why)) => {
                self.challenge = Some(challenge);
                Status::Offline(format!("{accounts}: {why}"))
            }
        };
    }

    /// Says where this will lead, before it is opened.
    pub(crate) fn set_server(&mut self, url: &str) {
        self.state.server = url.into();
    }

    pub(crate) fn user(&self) -> [u8; 32] {
        self.user
    }

    /// What others should call the user. If empty, that is the name of their
    /// account, if they have one.
    pub fn set_alias(&mut self, alias: &str) {
        self.chosen = clean_alias(alias);
        self.apply_alias();
    }

    fn apply_alias(&mut self) {
        let chosen = Some(&self.chosen).filter(|alias| !alias.is_empty());
        let alias = chosen.unwrap_or(&self.account).clone();
        if self.state.alias != alias {
            self.state.alias = alias;
            self.name_everyone();
            if self.state.is_online() {
                self.introduce();
            }
        }
    }

    /// Uses the code of an invite to log in. Set it before connecting. If it is
    /// for a channel, [`State::preview`] shows first what it leads to.
    pub fn set_invite(&mut self, code: String) {
        self.invite = code;
        self.accepts = false;
        self.state.preview = None;
    }

    /// Accepts what [`State::preview`] says. Returns whether to connect again
    /// for that.
    pub(crate) fn accept_invite(&mut self) -> bool {
        let Some(preview) = self.state.preview.clone() else {
            return false;
        };
        if self.state.is_online() {
            self.accept_invite_in_place();
            self.entering = Some(preview.channel);
            return false;
        }
        self.entering = Some(preview.channel);
        self.accepts = true;
        true
    }

    pub(crate) fn accept_invite_in_place(&mut self) {
        if !self.state.is_online() {
            return;
        }
        let Some(preview) = self.state.preview.as_ref() else {
            return;
        };
        let code = preview.code.clone();
        self.entering = None;
        self.send(Body::InviteAccept(pb::InviteAccept { code }));
        self.managed.insert(self.last_id);
        self.set_invite(String::new());
    }

    /// Looks at what an invite to a channel leads to, while online.
    pub(crate) fn look_invite(&mut self, code: &str) {
        let code = code.into();
        self.send(Body::InviteLook(pb::InviteLook { code }));
        self.managed.insert(self.last_id);
    }

    pub(crate) fn decline_invite(&mut self) {
        self.set_invite(String::new());
        self.entering = None;
    }

    /// Asks the server for an invite for so many people, which then appears in
    /// the state: into this channel only, or into the whole server if that is
    /// empty. Owners can let them see the `history` of the channel.
    pub fn create_invite(&mut self, people: u32, channel: &str, history: bool) {
        self.manage(Body::InviteCreate(pb::InviteCreate {
            people,
            channel: channel.into(),
            history,
        }));
    }

    /// Decides what people may do on the server, for owners.
    pub fn set_rules(&mut self, rules: Rules) {
        self.manage(Body::ServerRules(pb::ServerRules {
            sharing: write_allowed(rules.sharing),
            files: write_allowed(rules.files),
            file_space: rules.file_space,
            file_space_used: 0,
        }));
    }

    /// Decides who can invite others to the whole server, for owners.
    pub fn set_inviting(&mut self, inviting: &Inviting) {
        let policy = Some(write_policy(inviting));
        self.manage(Body::InvitePolicySet(pb::InvitePolicySet { policy }));
    }

    /// Lists a channel without changing an existing channel's access rules.
    pub fn create_channel(&mut self, name: &str, private: bool) {
        if !self.state.is_online() || !self.state.is_owner || !self.state.can_create_channel {
            return self.tell("Channel creation is unavailable on this server.");
        }
        if self
            .state
            .channels
            .iter()
            .any(|it| it.name == name && !it.remembered)
        {
            return self.tell("That channel already exists.");
        }
        self.manage(Body::ChannelSet(pb::ChannelSet {
            name: name.into(),
            private,
            create_only: true,
            ..Default::default()
        }));
    }

    /// Makes a channel, or decides who may enter it and invite others.
    pub fn set_channel(&mut self, name: &str, private: bool, inviting: &Inviting) {
        self.manage(Body::ChannelSet(pb::ChannelSet {
            name: name.into(),
            private,
            inviting: Some(write_policy(inviting)),
            remove: false,
            create_only: false,
        }));
    }

    /// Deletes a channel with everything in it, for owners.
    pub fn remove_channel(&mut self, name: &str) {
        self.watched.take_if(|it| it == name);
        self.state.access = None;
        self.manage(Body::ChannelSet(pb::ChannelSet {
            name: name.into(),
            remove: true,
            ..Default::default()
        }));
    }

    /// Takes back access to a channel. `None` for the user's own.
    pub fn revoke(&mut self, name: &str, user: Option<[u8; 32]>) {
        self.manage(Body::ChannelRevoke(pb::ChannelRevoke {
            name: name.into(),
            user: user.map_or_else(Vec::new, |it| it.to_vec()).into(),
        }));
    }

    /// Keeps [`State::access`] for this channel, for owners.
    pub fn watch_channel(&mut self, name: Option<&str>) {
        self.watched = name.map(Into::into);
        self.state.access = None;
        self.list_members();
    }

    /// Whether others on this server can find the user by name.
    pub fn set_discoverable(&mut self, on: bool) {
        if self.state.is_online() {
            self.state.discoverable = on;
            self.send(Body::Discoverable(pb::Discoverable { on }));
        }
    }

    /// Looks for people who let others find them. Empty to end that.
    pub fn search_people(&mut self, text: &str) {
        self.state.found = None;
        if self.state.is_online() && !text.trim().is_empty() {
            let text = text.trim().into();
            self.send(Body::PeopleSearch(pb::PeopleSearch { text }));
        }
    }

    /// Takes back someone's membership, for owners.
    pub fn remove_member(&mut self, user: [u8; 32]) {
        let user = user.to_vec().into();
        self.manage(Body::MemberRemove(pb::MemberRemove { user }));
    }

    /// Makes an invite worthless, for owners and whoever made it.
    pub fn cancel_invite(&mut self, code: &str) {
        let code = code.into();
        self.state.invite.take_if(|it| it.code == code);
        self.manage(Body::InviteCancel(pb::InviteCancel { code }));
    }

    /// Whether to keep [`State::roster`], for owners.
    pub fn watch_members(&mut self, watch: bool) {
        self.watching = watch;
        self.state.roster = None;
        self.list_members();
    }

    /// Asks for a change to who has access, and to see the result.
    fn manage(&mut self, change: Body) {
        if self.state.is_online() {
            self.send(change);
            self.managed.insert(self.last_id);
            self.list_members();
        }
    }

    fn list_members(&mut self) {
        if !self.state.is_online() {
            return;
        }
        if self.watching && self.state.can_manage {
            self.send(Body::MembersRequest(pb::MembersRequest {}));
        }
        if self.watching && self.state.is_owner {
            self.send(Body::ServerRulesRequest(pb::ServerRulesRequest {}));
        }
        if let Some(name) = self.watched.clone().filter(|_| self.state.is_owner) {
            self.send(Body::ChannelAccessRequest(pb::ChannelAccessRequest {
                name,
            }));
        }
    }

    pub fn dismiss_invite(&mut self) {
        self.state.invite = None;
    }

    /// A position from the last world must never reach another channel.
    pub(crate) fn set_hearing(&mut self, hearing: Option<Hearing>) {
        self.hearing = hearing;
        self.pose = None;
        self.sent_pose = None;
        self.on_phone = false;
    }

    /// Cheap enough to call every frame.
    pub fn set_pose(&mut self, pose: Pose) {
        self.pose = Some(pose);
    }

    /// Shows people in a world whether the user is looking at their phone.
    pub fn set_on_phone(&mut self, on_phone: bool) {
        self.on_phone = on_phone;
    }
}

/// What happened on the connection to the server.
impl Session {
    /// `url` is where the connection leads.
    pub fn opened(&mut self, url: &str) {
        let Some(address) = pb::address(url) else {
            self.state.status = Status::Refused("this server's address is not usable".into());
            return;
        };
        self.address = address;
        self.state.server = url.into();
        self.state.needs_invite = false;
        self.state.channels_ready = false;
        self.state.status = Status::Connecting;
        self.send(Body::ClientHello(pb::ClientHello {
            supported_versions: vec![pb::VERSION],
            capabilities: Vec::new(),
            public_key: self.identity.public_key().to_vec().into(),
        }));
    }

    /// As [`Self::opened`], but by way of the server at `gateway`.
    pub(crate) fn opened_through(&mut self, url: &str, gateway: &str) {
        self.gateway = pb::address(gateway).unwrap_or_default();
        self.opened(url);
    }

    /// Gives up on connecting, if `other` had to.
    pub(crate) fn follow(&mut self, other: &Status) {
        self.state.home_denied = matches!(other, Status::Refused(_) | Status::SignIn(_));
        if let Status::Refused(_) | Status::SignIn(_) = other {
            self.state.status = other.clone();
        }
    }

    /// Has the user think again about how to get in.
    pub(crate) fn refuse(&mut self, why: &str) {
        self.state.status = Status::Refused(why.into());
    }

    fn log_in(&mut self, challenge: &[u8], pass: Vec<u8>) {
        let signature = self.identity.sign(&self.address, &self.gateway, challenge);
        self.send(Body::AuthProof(pb::AuthProof {
            signature: signature.to_vec().into(),
            address: self.address.clone(),
            gateway: self.gateway.clone(),
            pass: pass.into(),
            invite: self.invite.clone(),
            accept_invite: self.accepts,
        }));
    }

    /// Returns how long to wait before connecting again, if that is worth it.
    pub fn closed(&mut self, reason: &str) -> Option<Duration> {
        let mut members = self.state.members.values();
        let was_ringing = !self.state.calling.is_empty() && !members.any(|it| it.in_voice);
        self.grant = None;
        self.sender = None;
        if self.waiting.take().is_some() {
            self.delivery_failed("not sent: lost the connection while getting keys");
        }
        if !self.unconfirmed.is_empty() {
            self.unconfirmed.clear();
            self.delivery_failed("lost the connection before delivery was confirmed");
        }
        self.consented = None;
        self.consent_due = Some(self.ticks);
        self.ended.clear();
        self.met.clear();
        if !std::mem::take(&mut self.unsent.1).is_empty() {
            self.delivery_failed("not sent: lost the connection");
        }
        self.files.interrupt();
        self.state.rules = None;
        self.clear_members();
        self.leave_past();
        self.state.roster = None;
        self.state.access = None;
        self.state.found = None;
        self.state.calling.clear();
        self.forget_rings();
        self.close_relay();
        self.state.id.clear();
        self.challenge = None;
        self.managed.clear();
        if let Status::Refused(_) | Status::SignIn(_) = self.state.status {
            self.set_voice(false);
            self.files.fail("the server does not let you in");
            self.follow_files();
            // Nobody knows whether they ever come back.
            self.leave_shares();
            return None;
        }
        self.state.status = Status::Offline(reason.into());
        if was_ringing {
            // The call is over, so there is nothing to come back to.
            self.set_voice(false);
        }
        let delay = self.backoff;
        self.backoff = (delay * 2).min(MAX_BACKOFF);
        Some(delay)
    }

    pub fn received(&mut self, message: &[u8]) {
        let Ok(envelope) = Envelope::decode(message) else {
            return self.notice("the server sent something unreadable");
        };
        let request_id = envelope.request_id;
        let Some(body) = envelope.body else {
            return;
        };
        if let Body::TextEvent(event) = &body
            && is_direct(&event.scope)
        {
            self.note_direct(event);
        }
        let channel = &self.state.channel;
        match body {
            Body::Error(error)
                if !self.state.is_online()
                    && matches!(error.code.as_str(), "not_saved" | "internal") =>
            {
                self.challenge = None;
                self.state.status = Status::Offline(error.message);
            }
            Body::Error(error) if error.code == "pass_expired" => {
                if !self.accounts.is_empty() && self.pass.is_empty() {
                    self.pass_expired = true;
                }
            }
            Body::Error(error)
                if matches!(
                    error.code.as_str(),
                    "removed" | "other_user" | "invalid_pass"
                ) =>
            {
                self.state.status = Status::Refused(error.message);
            }
            Body::ServerHello(hello) => {
                self.state.accounts.clone_from(&hello.accounts);
                if hello.accounts.is_empty() || !self.pass.is_empty() {
                    self.accounts.clear();
                    self.log_in(&hello.challenge, self.pass.clone());
                } else if accounts::is_usable(&hello.accounts, &self.address) {
                    self.accounts = hello.accounts;
                    self.challenge = Some(hello.challenge.into());
                } else {
                    let why = "its account service has no usable address";
                    self.state.status = Status::Refused(why.into());
                }
            }
            Body::SessionReady(ready) => {
                self.voice_id = ready.voice_id;
                self.state.status = Status::Online;
                self.state.id = ready.participant_id;
                self.state.handle = ready.handle;
                self.state.can_manage = ready.can_manage;
                self.state.discoverable = ready.discoverable;
                if let Ok(user) = ready.user.as_ref().try_into() {
                    self.user = user;
                    self.state.user = user;
                }
                self.state.is_owner = ready.is_owner;
                self.state.can_create_channel = false;
                self.name_everyone();
                self.wanted = None;
                self.state.has_directs = !ready.inbox.is_empty();
                if self.state.has_directs && self.remembers {
                    self.send(Body::DirectsRequest(pb::DirectsRequest {}));
                }
                self.ice_servers = ready.ice_servers;
                self.relayed_voices = (ready.relayed_voices as usize).min(MAX_VOICES);
                self.backoff = MIN_BACKOFF;
                if self.state.in_voice && self.is_exposed() {
                    self.state.in_voice = false;
                    self.state.audio.clear();
                    self.leave_shares();
                    self.explain_exposure();
                }
                if !self.state.alias.is_empty() {
                    self.introduce();
                }
                let code = std::mem::take(&mut self.invite);
                if code.starts_with(pb::CHANNEL_CODE) && !self.accepts {
                    self.look_invite(&code);
                } else {
                    self.state.preview = None;
                }
                self.accepts = false;
                self.enter_channel();
                self.list_members();
            }
            Body::ChannelList(list) => self.list_channels(list),
            Body::ChannelAccess(access) if self.watched.as_ref() == Some(&access.name) => {
                let people = self.describe_people(access.people);
                let invites = self.open_invites(access.invites);
                self.follow_invite(&access.name, &invites);
                self.state.access = Some(ChannelAccess {
                    name: access.name,
                    private: access.private,
                    inviting: read_policy(access.inviting),
                    people,
                    invites,
                });
            }
            Body::ChannelGone(gone) => self.gone(&gone.scope),
            Body::InvitePreview(preview) => {
                let mut channels = self.state.channels.iter();
                self.state.preview = Some(Preview {
                    known: channels.any(|it| it.name == preview.channel),
                    code: preview.code,
                    channel: printable(&preview.channel),
                    history: preview.history,
                    guest: preview.guest,
                });
            }
            Body::PeopleFound(found) => {
                let people = found.people.into_iter().filter_map(|it| {
                    Some(Contact {
                        account: it.user.as_ref().try_into().ok()?,
                        handle: shown_alias(&it.handle, ""),
                        online: false,
                    })
                });
                self.state.found = Some(people.collect());
            }
            Body::Ack(_) if self.files.answered(request_id, None) => self.follow_files(),
            Body::Error(error) if self.files.answered(request_id, Some(&error)) => {
                self.follow_files();
            }
            Body::FileState(state) => {
                self.files.told(&state);
                self.follow_files();
            }
            Body::FileData(piece) => {
                self.files.received(&piece);
                self.follow_files();
            }
            Body::Allowances(allowed) => {
                self.state.can_share = allowed.share;
                self.state.file_limit = match allowed.send_files {
                    true => allowed.max_file_bytes.min(pb::MAX_FILE_BYTES),
                    false => 0,
                };
            }
            Body::Ack(_) if self.shares.are_asked(request_id) => {
                self.share_answered(request_id, None);
            }
            Body::Error(error) if self.shares.are_asked(request_id) => {
                self.share_answered(request_id, Some(&error));
            }
            Body::ShareEvent(event) if event.scope == *channel => self.share_event(event),
            Body::ShareWatch(watch) => self.share_unwatched(&watch),
            Body::ShareWatchers(news) => self.share_watchers(news),
            Body::ServerRules(rules) if self.watching => {
                self.state.rules = Some(Rules {
                    sharing: read_allowed(rules.sharing),
                    files: read_allowed(rules.files),
                    file_space: rules.file_space,
                    file_space_used: rules.file_space_used,
                });
            }
            Body::Error(error) if self.has_rung(request_id) => self.ring_failed(&error),
            Body::Error(error) if self.state.is_online() && self.consented == Some(request_id) => {
                self.close_direct(&error.message);
            }
            Body::Error(error) if self.state.is_online() && self.entry == request_id => {
                let channel = self.state.channel.clone();
                self.leave_view();
                // They may have lost it while they were away.
                if error.code == "not_allowed" && !is_direct(&channel) {
                    self.forget_channel(&channel);
                }
                self.tell(&error.message);
            }
            Body::BlockList(list) => {
                let people = list.people.into_iter().filter_map(|it| {
                    let user = it.user.as_ref().try_into().ok()?;
                    Some((user, shown_alias(&it.handle, "")))
                });
                self.listed_blocks = Some(people.collect());
            }
            Body::Ack(_) if self.unconfirmed.remove(&request_id).is_some() => {}
            Body::Error(error) if self.unconfirmed.remove(&request_id).is_some() => {
                self.delivery_failed(&format!("not sent: {}", error.message));
            }
            Body::Ack(_) if self.report == Some(request_id) => {
                self.report = None;
                self.notice("Reported to the owners of this server. They see who reported it.");
            }
            Body::MemberList(list) if self.watching => self.listed(list),
            Body::Invite(invite) => {
                self.state.invite = Some(self.open_invite(invite));
            }
            Body::Error(error) if self.ask.as_ref().is_some_and(|it| it.id == request_id) => {
                self.history_failed(&error.message);
            }
            Body::Ack(_) if self.managed.remove(&request_id) => {}
            Body::Error(error) if self.managed.remove(&request_id) => self.tell(&error.message),
            // A presence update sent with a refused subscription can fail too.
            Body::Error(error)
                if self.state.is_online()
                    && self.state.channel.is_empty()
                    && self.state.tip.is_some()
                    && matches!(error.code.as_str(), "not_in_scope" | "not_subscribed") => {}
            Body::Error(error) if self.state.is_online() => self.notice(&error.message),
            Body::Error(error) => {
                self.accepts = false;
                self.state.needs_invite =
                    matches!(&*error.code, "invite_required" | "invalid_invite");
                self.state.status = Status::Refused(error.message);
            }
            Body::PresenceEvent(event) if event.scope == *channel => self.presence(event),
            Body::VoiceEvent(event) if event.scope == *channel => self.voice(event),
            Body::VoiceKey(key) if key.scope == *channel => self.learn_key(key),
            Body::VoiceShare(share) if share.scope == *channel => self.receive_share(share),
            Body::SpatialEvent(event) if event.scope == *channel => self.moved(event),
            Body::TextEvent(event) if event.erased => self.erased(event),
            Body::TextEvent(event) if event.scope == *channel => self.text(event),
            // Nobody could show it later.
            Body::TextEvent(event) if is_direct(&event.scope) => {
                if event.number == 0 && self.remembers && !self.is_blocked(&event.user) {
                    self.show_elsewhere(&event);
                }
            }
            // A copy of what mentions the user.
            Body::TextEvent(event) => self.note_mention(event),
            Body::CallEvent(event) => self.follow_call(event),
            Body::MuteList(list) => {
                self.state.silenced = list.scopes.into_iter().collect();
            }
            Body::Direct(direct) => self.add_direct(direct),
            Body::DirectList(list) => {
                self.hidden.clear();
                self.forget_rings();
                let known: BTreeSet<_> = list.directs.iter().map(|it| it.scope.clone()).collect();
                self.state.directs.retain(|scope, direct| {
                    // Those in voice follow.
                    direct.talking.clear();
                    known.contains(scope)
                });
                for direct in list.directs {
                    self.add_direct(direct);
                }
            }
            Body::DirectRead(event) => {
                if let Some(direct) = self.state.directs.get_mut(&event.scope) {
                    direct.read = direct.read.max(event.number);
                    if direct.read >= direct.newest {
                        self.calm(&event.scope);
                    }
                }
            }
            Body::DirectCall(mut call) => {
                if let Some(direct) = self.state.directs.get_mut(&call.scope) {
                    call.talking.retain(|it| direct.people.contains(it));
                    direct.talking = call.talking;
                    if call.scope == self.state.channel {
                        let calling = &mut self.state.calling;
                        calling.retain(|it| !direct.talking.contains(it));
                    }
                }
            }
            Body::KeepEvent(event) if event.scope == *channel => self.keeps(&event),
            Body::History(history) if history.scope == *channel => self.history(history),
            Body::UtteranceEvent(event) if event.scope == *channel => self.uttered(event),
            Body::ObjectEvent(event) => {
                self.outputs.push_back(Output::Object(Object {
                    scope: event.scope,
                    name: event.name,
                    value: event.value.into(),
                    age: Duration::from_millis(event.age_ms),
                    writable: event.writable,
                }));
            }
            Body::RtcSignal(signal) => self.signal(signal),
            _ => {}
        }
    }

    fn describe_people(&self, people: Vec<pb::ServerMember>) -> Vec<Person> {
        let known = people.into_iter().filter_map(|it| {
            let user = <[u8; 32]>::try_from(it.user.as_ref()).ok()?;
            let handle = shown_alias(&it.handle, "");
            let alias = Some(clean_alias(&it.alias)).filter(|it| !it.is_empty());
            Some((user, alias.unwrap_or_else(|| handle.clone()), handle, it))
        });
        let known: Vec<_> = known.collect();
        let names = Names::new(known.iter().map(|(user, alias, ..)| (alias.as_str(), user)));
        let people = known.iter().map(|(user, alias, handle, it)| Person {
            user: *user,
            name: names.show(alias, user),
            is_owner: it.owner,
            is_me: *user == self.user,
            is_guest: it.guest,
            handle: handle.clone(),
        });
        let mut people: Vec<_> = people.collect();
        people.sort_by_key(|it| (!it.is_owner, it.is_guest, it.name.to_lowercase(), it.user));
        people
    }

    fn open_invites(&self, invites: Vec<pb::Invite>) -> Vec<OpenInvite> {
        let invites = invites.into_iter().map(|it| self.open_invite(it));
        let mut invites: Vec<_> = invites.collect();
        invites.sort_by(|a, b| (b.expires_ms, &b.code).cmp(&(a.expires_ms, &a.code)));
        invites
    }

    fn listed(&mut self, list: pb::MemberList) {
        let invites = self.open_invites(list.invites);
        // Nobody should send a link that no longer works.
        self.follow_invite("", &invites);
        self.state.roster = Some(Roster {
            people: self.describe_people(list.members),
            invites,
            inviting: read_policy(list.inviting),
        });
    }

    /// Keeps the shown invite as it is among those to a channel, or to the server.
    fn follow_invite(&mut self, channel: &str, open: &[OpenInvite]) {
        if let Some(shown) = self.state.invite.take_if(|it| it.channel == channel) {
            self.state.invite = open.iter().find(|it| it.code == shown.code).cloned();
        }
    }

    fn open_invite(&self, invite: pb::Invite) -> OpenInvite {
        OpenInvite {
            link: invite_link(&self.state.server, &invite.code),
            code: invite.code,
            expires_ms: invite.expires_ms,
            people: invite.people.max(1),
            channel: invite.channel,
            history: invite.history,
        }
    }

    fn list_channels(&mut self, list: pb::ChannelList) {
        let channels = list.channels.into_iter().map(|it| Channel {
            name: it.name,
            private: it.private,
            can_invite: it.can_invite,
            granted: it.granted,
            remembered: it.remembered,
        });
        let before = std::mem::replace(&mut self.state.channels, channels.collect());
        self.state.can_invite = list.can_invite;
        self.state.can_create_channel = list.can_create;
        self.state.channels_ready = true;
        self.state.is_guest = list.is_guest;
        self.state.made = self.open_invites(list.invites);
        if !self.state.is_owner
            && let Some(shown) = self.state.invite.take()
        {
            let mut made = self.state.made.iter();
            self.state.invite = made.find(|it| it.code == shown.code).cloned();
        }
        let mut gone = before;
        gone.retain(|it| {
            let mut channels = self.state.channels.iter();
            // The server says by itself when they have to leave the one in view.
            it.name != self.state.channel
                && !(it.remembered && it.name == list.evicted_shortcut)
                && channels.all(|known| known.name != it.name)
        });
        for channel in gone {
            self.forget_channel(&channel.name);
        }
        let entering = self.entering.take_if(|it| {
            let mut channels = self.state.channels.iter();
            channels.any(|channel| channel.name == *it)
        });
        if let Some(channel) = entering {
            self.state.preview = None;
            self.join(&channel);
        }
    }

    /// Shows nothing more of a channel that the user may not enter any more.
    fn forget_channel(&mut self, channel: &str) {
        self.pasts.remove(channel);
        self.state.mentioned.remove(channel);
        self.outputs.push_back(Output::Erase(Erase::Channel {
            server: self.state.server.clone(),
            channel: channel.into(),
        }));
    }

    /// The server has them out of here.
    fn gone(&mut self, scope: &str) {
        if self.state.channel != scope {
            return;
        }
        if is_direct(scope) {
            // The call is over, but they can still read.
            self.set_voice(false);
            self.clear_members();
            self.consented = None;
            self.consent_due = Some(self.ticks);
            self.enter_channel();
            return self.notice("the call has ended");
        }
        self.leave_view();
        self.forget_channel(scope);
        self.tell(&format!("You can no longer enter #{scope}."));
    }

    /// Goes home without asking the server, which has them out already.
    fn leave_view(&mut self) {
        self.set_voice(false);
        self.clear_members();
        self.leave_past();
        self.state.channel.clear();
        self.state.keep = None;
        self.state.writers.clear();
    }

    fn presence(&mut self, event: pb::PresenceEvent) {
        if event.present {
            if self
                .state
                .members
                .get(&event.participant_id)
                .is_some_and(|member| {
                    member.user[..] != event.user || member.handle != event.handle
                })
            {
                self.forget_key(&event.participant_id);
            }
            let member = self.state.members.entry(event.participant_id).or_default();
            member.alias = shown_alias(&event.alias, &event.handle);
            member.handle = event.handle;
            member.user = event.user.as_ref().try_into().unwrap_or_default();
            member.blocked = self.state.blocked.contains_key(&member.user);
        } else {
            self.forget_key(&event.participant_id);
            self.close(&event.participant_id);
            self.end_shares(|it| it.sharer == event.participant_id);
            self.state.members.remove(&event.participant_id);
        }
        self.name_everyone();
    }

    fn introduce(&mut self) {
        let alias = self.state.alias.clone();
        self.send(Body::Profile(pb::Profile { alias }));
    }

    /// Shows aliases, with a part of the key wherever several people would
    /// have the same name.
    fn name_everyone(&mut self) {
        let own = self.user;
        let me = std::iter::once((self.state.alias.as_str(), &own));
        let others = self
            .state
            .members
            .values()
            .map(|it| (it.alias.as_str(), &it.user));
        let names = Names::new(me.chain(others));
        self.state.name = names.show(&self.state.alias, &own);
        for member in self.state.members.values_mut() {
            member.name = names.show(&member.alias, &member.user);
        }
    }

    fn voice(&mut self, event: pb::VoiceEvent) {
        let peer = event.participant_id;
        let Some(member) = self.state.members.get_mut(&peer) else {
            return;
        };
        let before = std::mem::replace(&mut member.in_voice, event.active);
        let changed = before != event.active || member.voice_id != event.voice_id;
        member.voice_id = event.voice_id;
        member.muted = event.muted;
        // Nonsense, even NaN, counts as full volume.
        member.volume = event.volume.filter(|it| (0.0..=1.0).contains(it));
        if changed {
            self.voice_changed(&peer);
        }
        if event.active {
            // Otherwise only the volume has changed, or whether they are muted.
            if !before {
                self.offer(&peer);
            }
        } else {
            self.close(&peer);
        }
    }

    fn moved(&mut self, event: pb::SpatialEvent) {
        if let Some(member) = self.state.members.get_mut(&event.participant_id)
            && let Some(pose) = read_pose(&event)
        {
            member.pose = Some(pose);
            member.on_phone = event.on_phone;
        }
    }

    fn text(&mut self, event: pb::TextEvent) {
        let remark = (!event.missed_call).then(|| self.remark(0, &event.text, false, true));
        if event.participant_id == self.state.id {
            self.state.remark = remark;
        } else if let Some(member) = self.state.members.get_mut(&event.participant_id) {
            member.remark = remark.filter(|_| !member.blocked);
        } else if event.number == 0 && event.user.is_empty() {
            // Nobody could tell who that was.
            return;
        }
        if event.number > 0 {
            if let Some(ask) = &mut self.ask
                && ask.want != Want::Earlier
            {
                return ask.held.push(event);
            }
            let past = self.past();
            if event.number <= past.last {
                return;
            }
            past.last = event.number;
        }
        self.show_text(&event, false);
    }

    fn erased(&mut self, event: pb::TextEvent) {
        if event.scope == self.state.channel
            && let Some(ask) = &mut self.ask
        {
            ask.held.retain(|it| it.number != event.number);
        }
        self.outputs.push_back(Output::Erase(Erase::Message {
            server: self.state.server.clone(),
            channel: event.scope,
            number: event.number,
        }));
    }

    fn show_text(&mut self, event: &pb::TextEvent, earlier: bool) {
        if event.erased || self.is_blocked(&event.user) {
            return;
        }
        let entry = self.entry(event);
        if !event.handle.is_empty() && self.state.writers.len() < MAX_WRITERS {
            self.state.writers.insert(event.handle.clone());
        }
        self.add(entry, earlier);
    }

    /// Shows a message in another channel than the current one.
    fn show_elsewhere(&mut self, event: &pb::TextEvent) {
        let chat = Chat {
            server: self.state.server.clone(),
            channel: event.scope.clone(),
            entry: self.entry(event),
            earlier: false,
        };
        self.outputs.push_back(Output::Chat(chat));
    }

    fn entry(&self, event: &pb::TextEvent) -> Entry {
        let origin = if event.scope.starts_with("inbox/") {
            &event.origin
        } else {
            &event.scope
        };
        let mut files = event.files.clone();
        let text = if event.missed_call {
            files.clear();
            match event.user == self.user[..] {
                true => "Nobody answered".into(),
                false => "Missed call".into(),
            }
        } else if event.sealed.is_some() {
            let opened = self.grant.as_ref().and_then(|grant| {
                letters::open(&self.identity, &self.address, grant, &self.user, event)
            });
            let Some(letter) = opened else {
                return Entry::Notice(
                    "This device cannot open or verify an encrypted message.".into(),
                );
            };
            files = letter.files;
            letter.text
        } else if is_direct(origin) {
            let agents = self.state.directs.get(origin).is_some_and(|it| {
                matches!(
                    it.audience(origin, &self.user, &self.state.handle),
                    Some(Audience::Agents(_))
                )
            });
            if agents {
                event.text.clone()
            } else {
                // The server could have made this up.
                files.clear();
                format!("[Unencrypted] {}", event.text)
            }
        } else {
            event.text.clone()
        };
        let own = &self.state.handle;
        let calls = |handle: &&str| handle.eq_ignore_ascii_case(own);
        let mentions = event.handle != *own && pb::mentions(&text).iter().any(calls);
        Entry::Message {
            name: if event.sealed.is_some() && event.user != self.user[..] {
                event.handle.clone()
            } else {
                self.author(event)
            },
            text: printable(&text),
            timestamp_ms: event.timestamp_ms,
            mentions: mentions.then(|| own.clone()),
            number: event.number,
            user: event.user.as_ref().try_into().unwrap_or_default(),
            missed_call: event.missed_call,
            files: files::read(&files, &self.state.server, origin),
        }
    }

    /// Who wrote this, by the name they have now if they are here.
    fn author(&self, event: &pb::TextEvent) -> String {
        let members = &self.state.members;
        if event.number == 0 {
            if event.participant_id == self.state.id {
                return self.state.name.clone();
            }
            if let Some(member) = members.get(&event.participant_id) {
                return member.name.clone();
            }
        }
        let user: [u8; 32] = event.user.as_ref().try_into().unwrap_or_default();
        // Agents have the account of their person.
        let agent = is_agent(&event.handle).then_some(&event.handle);
        if user == self.user && agent.is_none() {
            return self.state.name.clone();
        }
        let is_author = |member: &&Member| {
            member.user == user && is_agent(&member.handle).then_some(&member.handle) == agent
        };
        if let Some(member) = members.values().find(is_author) {
            return member.name.clone();
        }
        // Nobody may be taken for someone who is here.
        let alias = shown_alias(&event.alias, &event.handle);
        let here = members.values().map(|it| (it.alias.as_str(), &it.user));
        let everyone = here.chain([(&*self.state.alias, &self.user), (&*alias, &user)]);
        Names::new(everyone).show(&alias, &user)
    }

    fn past(&mut self) -> &mut Past {
        self.pasts.entry(self.state.channel.clone()).or_default()
    }

    fn keeps(&mut self, event: &pb::KeepEvent) {
        let limit = match (event.keep, event.seconds) {
            (false, _) => Limit::Nothing,
            (true, 0) => Limit::Forever,
            (true, seconds) => Limit::Seconds(seconds),
        };
        let writable = event.writable;
        let keep = Keep {
            limit,
            writable,
            settled: true,
        };
        let before = self.state.keep.replace(keep);
        if before.is_none_or(|prior| prior.limit != limit) {
            self.sender = None;
        }
        self.request_keys();
        if let Some(before) = before.filter(|before| before.settled) {
            if before.limit != limit {
                self.notice(&limit.news());
            }
            if limit == Limit::Nothing {
                self.past().more = false;
            }
        } else if self.remembers {
            let past = self.past();
            if event.newest == 0 {
                // Whatever comes from now on is new.
                *past = Past {
                    first: 1,
                    last: past.last.max(1),
                    ..Past::default()
                };
            } else if past.last == 0 {
                self.ask(Want::Latest, Vec::new());
            } else if past.last < event.newest {
                self.ask(Want::Missed, Vec::new());
            }
        }
        self.past().limit = Some(limit);
        self.show_earlier();
    }

    fn ask(&mut self, want: Want, held: Vec<pb::TextEvent>) {
        let past = self.past();
        let (after, before) = match want {
            Want::Latest => (0, 0),
            Want::Missed => (past.last, 0),
            Want::Earlier => (0, past.first),
        };
        self.send(Body::HistoryRequest(pb::HistoryRequest {
            scope: self.state.channel.clone(),
            after,
            before,
        }));
        self.ask = Some(Ask {
            want,
            id: self.last_id,
            retry: None,
            held,
        });
        self.show_earlier();
    }

    fn history(&mut self, history: pb::History) {
        let Some(ask) = self.ask.take() else {
            return;
        };
        let mut messages = history.messages;
        let past = self.past();
        if ask.want == Want::Missed {
            messages.retain(|event| event.number > past.last);
            let more = history.more && !messages.is_empty();
            self.catch_up(messages);
            if more {
                return self.ask(Want::Missed, ask.held);
            }
        } else {
            if ask.want == Want::Earlier {
                messages.retain(|event| event.number < past.first);
            } else {
                past.last = messages.last().map_or(1, |event| event.number);
            }
            past.first = messages.first().map_or(1, |event| event.number);
            past.more = history.more && !messages.is_empty();
            for event in messages.iter().rev() {
                self.show_text(event, true);
            }
        }
        self.catch_up(ask.held);
        self.show_earlier();
    }

    /// Shows what the user has not seen of these.
    fn catch_up(&mut self, messages: Vec<pb::TextEvent>) {
        for event in messages {
            let past = self.past();
            if event.number > past.last {
                past.last = event.number;
                self.show_text(&event, false);
            }
        }
    }

    fn history_failed(&mut self, why: &str) {
        let retry = Some(self.ticks + HISTORY_RETRY);
        if let Some(ask) = &mut self.ask {
            ask.retry = retry;
            self.notice(&format!("no earlier messages for now: {why}"));
        }
    }

    /// Anything asked for will be asked for again on the way back in.
    fn leave_past(&mut self) {
        self.ask = None;
        let known = self.pasts.get(&self.state.channel);
        let known = known.and_then(|past| past.limit);
        if let Some(keep) = &mut self.state.keep {
            keep.settled = false;
            keep.limit = known.unwrap_or(keep.limit);
        }
        self.state.earlier = Earlier::Nothing;
    }

    fn show_earlier(&mut self) {
        let want = self.ask.as_ref().map(|ask| ask.want);
        self.state.earlier = match want {
            Some(Want::Latest | Want::Earlier) => Earlier::Loading,
            _ if self.past().more => Earlier::More,
            _ => Earlier::Nothing,
        };
    }

    fn uttered(&mut self, mut event: pb::UtteranceEvent) {
        if event.spoken {
            let Some(text) = self.decrypt_caption(&event) else {
                return;
            };
            event.text = text;
        } else if event.caption.is_some() {
            return;
        }
        let remark = self.remark(event.utterance_id, &event.text, event.spoken, false);
        let member = self.state.members.get_mut(&event.participant_id);
        if let Some(member) = member.filter(|it| !it.blocked) {
            // An update from before the latest utterance is late.
            let newest = member.remark.as_ref().map(|remark| remark.id);
            if newest.is_none_or(|newest| newest <= event.utterance_id) {
                member.remark = Some(remark);
            }
        }
    }

    fn remark(&self, id: u64, text: &str, spoken: bool, kept: bool) -> Remark {
        let length = text.chars().count() as u64;
        Remark {
            text: printable(text),
            spoken,
            kept,
            id,
            until: self.ticks + (REMARK + REMARK_PER_CHAR * length).min(MAX_REMARK),
        }
    }

    fn signal(&mut self, message: pb::RtcSignal) {
        if self.relayed_voices > 0 {
            let link = match message.video {
                true => self.state.video,
                false => self.state.relay,
            };
            // Never talks to participants, whatever the server says.
            if let (Some(Signal::AnswerSdp(sdp)), Some(link), true) =
                (message.signal, link, message.from_participant_id.is_empty())
            {
                self.outputs
                    .push_back(Output::Answer { link: link.id, sdp });
            }
            return;
        }
        let peer = message.from_participant_id;
        let Some(member) = self.state.members.get(&peer) else {
            return;
        };
        // Links exist only among those in voice.
        if !(self.state.in_voice && member.in_voice) {
            return;
        }
        let offers = self.offers_to(&peer);
        match (message.signal, member.link) {
            (Some(Signal::OfferSdp(sdp)), _) if !offers => self.open(&peer, Call::Answer(sdp)),
            (Some(Signal::AnswerSdp(sdp)), Some(link)) if offers => {
                self.outputs
                    .push_back(Output::Answer { link: link.id, sdp });
            }
            // BeamSpeak clients put their ICE candidates in the SDP.
            _ => {}
        }
    }

    fn enter_channel(&mut self) {
        self.leave_past();
        self.state.writers.clear();
        self.state.mentioned.remove(&self.state.channel);
        if self.state.channel.is_empty() {
            self.state.keep = None;
            return;
        }
        self.sent_pose = None;
        self.send(Body::Subscribe(pb::Subscribe {
            scope: self.state.channel.clone(),
            kinds: Vec::new(),
        }));
        self.entry = self.last_id;
        self.advertise_key();
        if self.state.in_voice {
            self.publish_voice();
        }
    }

    fn publish_voice(&mut self) {
        // Otherwise the server would refuse it.
        if self.needs_consent().is_some() && self.consented.is_none() {
            return;
        }
        if self.state.is_online() && !self.state.channel.is_empty() {
            self.send(Body::VoicePublish(pb::VoicePublish {
                scope: self.state.channel.clone(),
                stream_id: STREAM_ID.into(),
                volume: (self.volume < 1.0).then_some(self.volume),
                muted: self.state.muted,
            }));
            self.ring();
            if self.relayed_voices > 0 && self.state.relay.is_none() {
                self.open_relay();
            }
            self.announce_shares();
            self.follow_shares();
        }
    }

    /// Whether voice here would show the user's IP address to others although
    /// they do not want that.
    fn is_exposed(&self) -> bool {
        self.state.is_online() && self.relayed_voices == 0 && !self.direct_allowed
    }

    fn explain_exposure(&mut self) {
        self.notice(
            "This server does not relay voice, so others in voice could see your IP address. \
             To use voice here anyway, reconnect with direct voice allowed.",
        );
    }

    /// The number that a member's voice goes by, if there may be one.
    pub(crate) fn source(&self, member: &Member) -> Option<u64> {
        if self.relayed_voices > 0 {
            member.in_voice.then_some(member.voice_id.into())
        } else {
            Some(member.link?.id)
        }
    }

    fn clear_members(&mut self) {
        self.clear_shares();
        self.clear_media();
        for peer in self.peers() {
            self.close(&peer);
        }
        self.state.members.clear();
        self.name_everyone();
    }

    pub(crate) fn send(&mut self, body: Body) {
        let message = Envelope::new(self.next_id(), body).encode_to_vec();
        self.outputs.push_back(Output::Send(message));
    }

    pub(crate) fn notice(&mut self, text: &str) {
        if self.state.channel.is_empty() {
            return self.tell(text);
        }
        self.add(Entry::Notice(printable(text)), false);
    }

    /// As [`Self::notice`], also for those who look at no channel.
    pub(crate) fn tell(&mut self, text: &str) {
        self.state.tip = Some(printable(text));
        self.tip_until = self.ticks + TIP;
    }

    fn add(&mut self, entry: Entry, earlier: bool) {
        self.outputs.push_back(Output::Chat(Chat {
            server: self.state.server.clone(),
            channel: self.state.channel.clone(),
            entry,
            earlier,
        }));
    }

    fn next_id(&mut self) -> u64 {
        self.last_id += 1;
        self.last_id
    }

    fn peers(&self) -> Vec<String> {
        self.state.members.keys().cloned().collect()
    }
}

/// What happened on voice links and sound devices.
impl Session {
    /// The link's own offer or answer is ready, ICE candidates included.
    pub fn link_described(&mut self, link: u64, sdp: String) {
        let is = |relay: Option<Link>| relay.is_some_and(|relay| relay.id == link);
        let video = is(self.state.video);
        if video || is(self.state.relay) {
            return self.send(Body::RtcSignal(pb::RtcSignal {
                signal: Some(Signal::OfferSdp(without_addresses(&sdp))),
                video,
                ..Default::default()
            }));
        }
        let Some((peer, _)) = self.find_link(link) else {
            return;
        };
        let signal = if self.offers_to(&peer) {
            Signal::OfferSdp(sdp)
        } else {
            Signal::AnswerSdp(sdp)
        };
        self.send(Body::RtcSignal(pb::RtcSignal {
            signal: Some(signal),
            to_participant_id: peer,
            ..Default::default()
        }));
    }

    pub fn link_connected(&mut self, link: u64) {
        let since = self.ticks;
        if let Some(link) = self.live_link(link) {
            link.phase = LinkPhase::Connected;
            link.since = since;
        }
    }

    pub fn link_failed(&mut self, link: u64) {
        let since = self.ticks;
        if let Some(found) = self.live_link(link) {
            found.phase = LinkPhase::Failed;
            found.since = since;
            self.outputs.push_back(Output::Close { link });
        }
    }

    /// Reports whether the user is talking, and whose voices are heard, by
    /// their numbers as in [`Self::gains`].
    pub fn set_speaking(&mut self, me: bool, sources: &BTreeSet<u64>) {
        self.state.speaking = me && self.state.in_voice;
        let mut members = std::mem::take(&mut self.state.members);
        for member in members.values_mut() {
            let source = self.source(member);
            member.speaking = source.is_some_and(|source| sources.contains(&source));
        }
        self.state.members = members;
    }

    pub fn set_audio(&mut self, description: String) {
        if self.state.in_voice {
            self.state.audio = description;
        }
    }

    /// Handles everything that depends on time. Call once per [`TICK`].
    pub fn tick(&mut self) {
        self.ticks += 1;
        let ticks = self.ticks;
        self.files.tick(ticks);
        self.follow_files();
        self.rotate_media();
        self.tick_shares();
        self.tick_rings();
        if self
            .waiting
            .as_ref()
            .is_some_and(|it| ticks - it.started > LINK_TIMEOUT)
        {
            self.waiting = None;
            self.delivery_failed("not sent: timed out preparing the encrypted conversation");
        }
        let before = self.unconfirmed.len();
        self.unconfirmed
            .retain(|_, sent| ticks - *sent <= LINK_TIMEOUT);
        if self.unconfirmed.len() < before {
            self.delivery_failed(
                "delivery not confirmed: check the conversation before trying again",
            );
        }
        if !self.unsent.1.is_empty() && ticks - self.unsent.0 > LINK_TIMEOUT {
            self.unsent.1.clear();
            self.delivery_failed("not sent: the account service did not answer");
        }
        if ticks.is_multiple_of(ROSTER_TICKS) {
            self.list_members();
        }
        if ticks > self.tip_until {
            self.state.tip = None;
        }
        if let Some(ask) = &mut self.ask
            && ask.retry.is_some_and(|retry| retry <= ticks)
        {
            let (want, held) = (ask.want, std::mem::take(&mut ask.held));
            self.ask(want, held);
        }
        let members = self.state.members.values_mut();
        let remarks = members.map(|member| &mut member.remark);
        for remark in remarks.chain([&mut self.state.remark]) {
            if remark.as_ref().is_some_and(|remark| remark.until <= ticks) {
                *remark = None;
            }
        }
        if let Some(link) = self.state.relay {
            match link.phase {
                LinkPhase::Connecting if self.age(&link) >= LINK_TIMEOUT => {
                    self.link_failed(link.id);
                }
                LinkPhase::Failed if self.age(&link) >= LINK_RETRY => self.open_relay(),
                _ => {}
            }
        }
        for peer in self.peers() {
            let Some(link) = self.state.members[&peer].link else {
                continue;
            };
            match link.phase {
                LinkPhase::Connecting if self.age(&link) >= LINK_TIMEOUT => {
                    self.link_failed(link.id);
                }
                LinkPhase::Failed if self.age(&link) >= LINK_RETRY => self.offer(&peer),
                _ => {}
            }
        }
        let pose = self.pose.map(|pose| (pose, self.on_phone));
        if pose != self.sent_pose
            && let Some((pose, on_phone)) = pose
            && self.state.is_online()
            && !self.state.channel.is_empty()
            && !is_direct(&self.state.channel)
        {
            self.sent_pose = Some((pose, on_phone));
            let sequence = self.next_id();
            let update = pb::SpatialUpdate {
                on_phone,
                ..write_pose(&pose, &self.state.channel, sequence)
            };
            self.send(Body::SpatialUpdate(update));
        }
    }

    /// Of any two participants, the one with the smaller id makes the offers.
    fn offers_to(&self, peer: &str) -> bool {
        self.state.id.as_str() < peer
    }

    /// Calls `peer` if both are in voice and it is up to this side.
    fn offer(&mut self, peer: &str) {
        let direct = self.relayed_voices == 0;
        let both = self.state.in_voice && self.state.members[peer].in_voice;
        if direct && both && self.offers_to(peer) {
            self.open(peer, Call::Offer);
        }
    }

    fn open(&mut self, peer: &str, call: Call) {
        self.close(peer);
        let link = self.new_link();
        if let Some(member) = self.state.members.get_mut(peer) {
            member.link = Some(link);
            let link = link.id;
            self.outputs.push_back(Output::Open { link, call });
            self.link_opened(Some(peer));
        }
    }

    fn open_relay(&mut self) {
        self.close_relay();
        let link = self.new_link();
        self.state.relay = Some(link);
        let voices = self.relayed_voices;
        self.outputs.push_back(Output::Open {
            link: link.id,
            call: Call::Relay { voices },
        });
        self.link_opened(None);
    }

    fn close_relay(&mut self) {
        if let Some(link) = self.state.relay.take()
            && link.phase != LinkPhase::Failed
        {
            self.outputs.push_back(Output::Close { link: link.id });
        }
    }

    fn new_link(&mut self) -> Link {
        Link {
            id: self.next_id(),
            phase: LinkPhase::Connecting,
            since: self.ticks,
        }
    }

    /// Ticks since a link's phase began.
    fn age(&self, link: &Link) -> u64 {
        self.ticks - link.since
    }

    fn close(&mut self, peer: &str) {
        if let Some(member) = self.state.members.get_mut(peer) {
            member.speaking = false;
            if let Some(link) = member.link.take()
                && link.phase != LinkPhase::Failed
            {
                self.outputs.push_back(Output::Close { link: link.id });
            }
        }
    }

    /// Any link, unless it was closed or has failed.
    fn live_link(&mut self, id: u64) -> Option<&mut Link> {
        let direct = self.state.members.values_mut();
        let mut links = direct
            .filter_map(|member| member.link.as_mut())
            .chain(&mut self.state.relay)
            .chain(&mut self.state.video);
        links.find(|link| link.id == id && link.phase != LinkPhase::Failed)
    }

    /// The link and whose it is, unless it was closed or has failed.
    fn find_link(&self, id: u64) -> Option<(String, Link)> {
        self.state.members.iter().find_map(|(peer, member)| {
            let link = member.link?;
            let live = link.id == id && link.phase != LinkPhase::Failed;
            live.then(|| (peer.clone(), link))
        })
    }
}

/// An SDP without this machine's addresses, which the relay does not need: it
/// answers to wherever voice comes from.
fn without_addresses(sdp: &str) -> String {
    let lines = sdp.split_inclusive('\n');
    lines
        .filter(|line| {
            !["a=candidate:", "a=rtcp:"]
                .iter()
                .any(|it| line.starts_with(it))
        })
        .map(|line| match line.starts_with("c=") {
            true => "c=IN IP4 0.0.0.0\r\n",
            false => line,
        })
        .collect()
}

/// Control characters could take over a terminal. Line breaks are kept.
fn printable(text: &str) -> String {
    text.replace(|c: char| c.is_control() && c != '\n', " ")
}

fn read_allowed(allowed: i32) -> Allowed {
    match pb::Allowed::try_from(allowed) {
        Ok(pb::Allowed::Everyone) => Allowed::Everyone,
        Ok(pb::Allowed::Members) => Allowed::Members,
        _ => Allowed::Nobody,
    }
}

fn write_allowed(allowed: Allowed) -> i32 {
    let allowed = match allowed {
        Allowed::Nobody => pb::Allowed::Nobody,
        Allowed::Members => pb::Allowed::Members,
        Allowed::Everyone => pb::Allowed::Everyone,
    };
    allowed.into()
}

fn write_policy(inviting: &Inviting) -> pb::InvitePolicy {
    let (who, selected) = match inviting {
        Inviting::Owners => (pb::Inviting::Unspecified, None),
        Inviting::Selected(people) => (pb::Inviting::Selected, Some(people)),
        Inviting::Anyone => (pb::Inviting::Anyone, None),
    };
    let selected = selected.into_iter().flatten();
    pb::InvitePolicy {
        who: who.into(),
        selected: selected.map(|it| it.to_vec().into()).collect(),
    }
}

fn read_policy(policy: Option<pb::InvitePolicy>) -> Inviting {
    let policy = policy.unwrap_or_default();
    match policy.who() {
        pb::Inviting::Unspecified => Inviting::Owners,
        pb::Inviting::Anyone => Inviting::Anyone,
        pb::Inviting::Selected => {
            let people = policy.selected.iter();
            Inviting::Selected(
                people
                    .filter_map(|it| it.as_ref().try_into().ok())
                    .collect(),
            )
        }
    }
}

fn write_pose(pose: &Pose, scope: &str, sequence: u64) -> pb::SpatialUpdate {
    let [x, y, z] = pose.position;
    let position = pb::Vector3 { x, y, z };
    let [x, y, z, w] = pose.orientation;
    let orientation = pb::Quaternion { x, y, z, w };
    pb::SpatialUpdate {
        scope: scope.into(),
        position: Some(position),
        orientation: Some(orientation),
        sequence,
        on_phone: false,
    }
}

/// Rejects poses that would put NaN into anything computed from them.
fn read_pose(event: &pb::SpatialEvent) -> Option<Pose> {
    let (p, q) = (event.position?, event.orientation?);
    let position = [p.x, p.y, p.z];
    let length = (q.x * q.x + q.y * q.y + q.z * q.z + q.w * q.w).sqrt();
    let valid = length.is_normal() && position.iter().all(|v| v.is_finite());
    valid.then(|| Pose {
        position,
        orientation: [q.x, q.y, q.z, q.w].map(|v| v / length),
    })
}

#[cfg(test)]
mod tests {
    use beamspeak_voice::proximity::Falloff;

    use super::*;

    const ME: &str = "m";

    /// Online at a server without a relay, with direct voice allowed.
    fn session(falloff: Option<Falloff>) -> Session {
        let mut session = Session::new(Identity::from_seed([7; 32]), falloff.map(Into::into));
        session.allow_direct_voice(true);
        session.join("lobby");
        login(&mut session);
        session
    }

    /// Online at a server with a relay.
    fn relayed(falloff: Option<Falloff>) -> Session {
        let mut session = Session::new(Identity::from_seed([7; 32]), falloff.map(Into::into));
        session.join("lobby");
        login_with(&mut session, 8);
        session
    }

    fn login(session: &mut Session) {
        login_with(session, 0);
    }

    fn login_with(session: &mut Session, relayed_voices: u32) {
        session.opened("ws://localhost:8080");
        let ready = pb::SessionReady {
            participant_id: ME.into(),
            relayed_voices,
            ..Default::default()
        };
        receive(session, Body::SessionReady(ready));
    }

    fn receive(session: &mut Session, body: Body) {
        session.received(&Envelope::new(0, body).encode_to_vec());
    }

    fn enters(session: &mut Session, peer: &str) {
        let event = pb::PresenceEvent {
            scope: "lobby".into(),
            participant_id: peer.into(),
            present: true,
            user: vec![0xbb; 32].into(),
            ..Default::default()
        };
        receive(session, Body::PresenceEvent(event));
    }

    #[test]
    fn owners_see_everyone_with_access_while_they_look() {
        let mut session = session(None);
        let asks = |session: &mut Session| {
            let sent = std::iter::from_fn(|| session.poll());
            sent.filter(|output| match output {
                Output::Send(bytes) => {
                    let body = Envelope::decode(&bytes[..]).unwrap().body;
                    matches!(body, Some(Body::MembersRequest(_)))
                }
                _ => false,
            })
            .count()
        };
        session.watch_members(true);
        assert_eq!(asks(&mut session), 0, "only owners may ask");
        session.state.can_manage = true;
        session.watch_members(true);
        assert_eq!(asks(&mut session), 1);

        let own = session.user;
        let member = |user: [u8; 32], alias: &str, owner| pb::ServerMember {
            user: user.to_vec().into(),
            alias: alias.into(),
            owner,
            ..Default::default()
        };
        let list = |codes: &[&str]| {
            let invite = |code: &&str| pb::Invite {
                code: code.to_string(),
                expires_ms: 1,
                people: 4,
                ..Default::default()
            };
            Body::MemberList(pb::MemberList {
                members: vec![
                    member([1; 32], "Zoe", false),
                    member([2; 32], "ann", false),
                    member([3; 32], "Ann", false),
                    member(own, "", true),
                ],
                invites: codes.iter().map(invite).collect(),
                inviting: None,
            })
        };
        let invite = |code: &str| {
            let code = code.into();
            Body::Invite(pb::Invite {
                code,
                expires_ms: 1,
                people: 5,
                ..Default::default()
            })
        };
        receive(&mut session, invite("a"));
        receive(&mut session, list(&["a", "b"]));
        let roster = session.state().roster.clone().unwrap();
        let names: Vec<_> = roster.people.iter().map(|it| it.name.as_str()).collect();
        let me = identity::name(&own);
        assert_eq!(names, [&me, "ann#02020202", "Ann#03030303", "Zoe"]);
        assert!(roster.people[0].is_me && roster.people[0].is_owner);
        assert_eq!(roster.invites.len(), 2);
        let shown = session.state().invite.clone().unwrap();
        assert_eq!(shown.people, 4, "someone used it meanwhile");

        // Once used or cancelled, a link is of no use.
        session.cancel_invite("a");
        assert_eq!(asks(&mut session), 1);
        receive(&mut session, list(&["b"]));
        assert_eq!(session.state().invite, None);

        (0..ROSTER_TICKS * 3).for_each(|_| session.tick());
        assert_eq!(asks(&mut session), 3, "nobody says who came");
        session.watch_members(false);
        receive(&mut session, list(&[]));
        assert_eq!(session.state().roster, None);
    }

    fn voice(session: &mut Session, peer: &str, active: bool) {
        let event = pb::VoiceEvent {
            scope: "lobby".into(),
            participant_id: peer.into(),
            stream_id: "voice".into(),
            active,
            voice_id: 70,
            volume: None,
            muted: false,
        };
        receive(session, Body::VoiceEvent(event));
    }

    fn signal(session: &mut Session, peer: &str, signal: Signal) {
        let signal = pb::RtcSignal {
            signal: Some(signal),
            to_participant_id: ME.into(),
            from_participant_id: peer.into(),
            ..Default::default()
        };
        receive(session, Body::RtcSignal(signal));
    }

    fn moves(session: &mut Session, peer: &str, x: f32, w: f32) {
        let (y, z) = (0.0, 0.0);
        let event = pb::SpatialEvent {
            scope: "lobby".into(),
            participant_id: peer.into(),
            position: Some(pb::Vector3 { x, y, z }),
            orientation: Some(pb::Quaternion { x: 0.0, y, z, w }),
            sequence: 1,
            on_phone: false,
        };
        receive(session, Body::SpatialEvent(event));
    }

    fn drain(session: &mut Session) -> Vec<Output> {
        std::iter::from_fn(|| session.poll()).collect()
    }

    /// Messages to the server among the pending outputs.
    fn sent(session: &mut Session) -> Vec<Body> {
        let outputs = drain(session).into_iter();
        let sent = outputs.filter_map(|output| match output {
            Output::Send(bytes) => Envelope::decode(bytes.as_slice()).unwrap().body,
            _ => None,
        });
        sent.collect()
    }

    /// The signal among the pending outputs.
    fn sent_signal(session: &mut Session) -> Option<Signal> {
        sent(session).into_iter().find_map(|body| match body {
            Body::RtcSignal(message) => message.signal,
            _ => None,
        })
    }

    /// Link instructions among the pending outputs.
    fn link_outputs(session: &mut Session) -> Vec<Output> {
        let mut outputs = drain(session);
        outputs.retain(|output| !matches!(output, Output::Send(_) | Output::Chat(_)));
        outputs
    }

    /// Joins voice with `peer` and returns the resulting link, if any.
    fn call(session: &mut Session, peer: &str) -> Option<u64> {
        session.set_voice(true);
        enters(session, peer);
        voice(session, peer, true);
        session.state().members[peer].link.map(|link| link.id)
    }

    fn wait(session: &mut Session, ticks: u64) {
        (0..ticks).for_each(|_| session.tick());
    }

    #[test]
    fn servers_cannot_write_in_the_name_of_a_contact() {
        let mut session = session(None);
        let scope = "direct/1".to_string();
        let person = |handle: &str| pb::Person {
            handle: handle.into(),
            ..Default::default()
        };
        session.add_direct(pb::Direct {
            scope: scope.clone(),
            people: vec![person("Ann"), person("Bob")],
            ..Default::default()
        });
        let stored = pb::File {
            id: vec![1; 16].into(),
            key: vec![2; 32].into(),
            size: 5,
        };
        let file = pb::Attachment {
            name: "photo.jpg".into(),
            media_type: "image/jpeg".into(),
            content: Some(stored),
            ..Default::default()
        };
        let mut event = pb::TextEvent {
            scope,
            handle: "Bob".into(),
            user: vec![2; 32].into(),
            files: vec![file],
            ..Default::default()
        };
        let shown = |event: &pb::TextEvent| match session.entry(event) {
            Entry::Message { text, files, .. } => (text, files.len()),
            _ => panic!("no message"),
        };
        assert_eq!(shown(&event), ("[Unencrypted] ".into(), 0));
        event.missed_call = true;
        assert_eq!(shown(&event), ("Missed call".into(), 0));
        // Everyone in a channel reads what the server does.
        event.missed_call = false;
        event.scope = "lobby".into();
        assert_eq!(shown(&event), (String::new(), 1));
    }

    #[test]
    fn a_message_follows_its_files_even_after_a_break() {
        let mut session = session(None);
        let file = NewFile {
            name: "notes.txt".into(),
            data: b"hello".to_vec(),
            ..Default::default()
        };
        drain(&mut session);
        session.send_files("look", vec![file.clone()]);
        assert!(session.state().sending.is_empty(), "not allowed yet");
        assert!(matches!(&drain(&mut session)[..], [Output::Chat(_)]));

        let allowed = pb::Allowances {
            send_files: true,
            max_file_bytes: 1000,
            ..Default::default()
        };
        receive(&mut session, Body::Allowances(allowed));
        assert!(session.state().check_file("a", 1000).is_ok());
        assert!(session.state().check_file("a", 1001).is_err());
        session.send_files("look", vec![file]);
        assert_eq!(session.state().sending.len(), 1);
        assert!(matches!(&sent(&mut session)[..], [Body::FileStart(_)]));
        session.closed("gone");
        assert_eq!(session.state().sending.len(), 1);
        login(&mut session);
        receive(&mut session, Body::Allowances(allowed));
        wait(&mut session, 1);
        let bodies = sent(&mut session);
        let start = bodies.iter().find_map(|it| match it {
            Body::FileStart(it) => Some(it.clone()),
            _ => None,
        });
        let state = pb::FileState {
            id: start.expect("it starts again").id,
            received: 0,
        };
        receive(&mut session, Body::FileState(state));
        assert!(matches!(&sent(&mut session)[..], [Body::FileData(_)]));
        let ack = Envelope::new(session.last_id, Body::Ack(pb::Ack::default()));
        session.received(&ack.encode_to_vec());
        let bodies = sent(&mut session);
        let [Body::TextPublish(said)] = &bodies[..] else {
            panic!("{bodies:?}");
        };
        assert_eq!((&*said.scope, &*said.text), ("lobby", "look"));
        assert!(session.state().sending.is_empty());

        let mut session = self::session(None);
        enters(&mut session, "z");
        drain(&mut session);
        let event = pb::TextEvent {
            scope: "lobby".into(),
            participant_id: "z".into(),
            files: said.files.clone(),
            ..Default::default()
        };
        receive(&mut session, Body::TextEvent(event));
        let outputs = drain(&mut session);
        let [Output::Chat(Chat { entry, .. })] = &outputs[..] else {
            panic!("{outputs:?}");
        };
        let Entry::Message { files, .. } = entry else {
            panic!("{entry:?}");
        };
        assert_eq!(files[0].name, "notes.txt");
    }

    #[test]
    fn the_smaller_id_offers() {
        let mut session = session(None);
        let link = call(&mut session, "z").unwrap();
        let call = Call::Offer;
        assert_eq!(link_outputs(&mut session), [Output::Open { link, call }]);

        session.link_described(link, "mine".into());
        let mine = Signal::OfferSdp("mine".into());
        assert_eq!(sent_signal(&mut session), Some(mine));

        signal(&mut session, "z", Signal::OfferSdp("out of turn".into()));
        signal(&mut session, "z", Signal::AnswerSdp("theirs".into()));
        let sdp = "theirs".into();
        assert_eq!(link_outputs(&mut session), [Output::Answer { link, sdp }]);
    }

    #[test]
    fn the_larger_id_answers() {
        let mut session = session(None);
        assert_eq!(call(&mut session, "a"), None);
        signal(&mut session, "a", Signal::OfferSdp("theirs".into()));
        let link = session.state().members["a"].link.unwrap().id;
        let call = Call::Answer("theirs".into());
        assert_eq!(link_outputs(&mut session), [Output::Open { link, call }]);

        session.link_described(link, "mine".into());
        let mine = Signal::AnswerSdp("mine".into());
        assert_eq!(sent_signal(&mut session), Some(mine));
    }

    #[test]
    fn offers_are_ignored_unless_both_are_in_voice() {
        let mut session = session(None);
        enters(&mut session, "a");
        signal(&mut session, "a", Signal::OfferSdp("early".into()));
        session.set_voice(true);
        signal(&mut session, "a", Signal::OfferSdp("not in voice".into()));
        signal(&mut session, "stranger", Signal::OfferSdp("who?".into()));
        assert_eq!(link_outputs(&mut session), []);
    }

    #[test]
    fn relayed_voice_never_talks_to_participants() {
        let mut session = relayed(None);
        enters(&mut session, "z");
        voice(&mut session, "z", true);
        session.set_voice(true);
        let link = session.state().relay.unwrap().id;
        let call = Call::Relay { voices: 8 };
        assert_eq!(link_outputs(&mut session), [Output::Open { link, call }]);

        let sdp = "v=0\r\nc=IN IP4 10.1.2.3\r\na=candidate:1 1 udp 1 10.1.2.3 9 typ host\r\na=rtcp:9 IN IP4 10.1.2.3\r\na=x\r\n";
        session.link_described(link, sdp.into());
        let offer = "v=0\r\nc=IN IP4 0.0.0.0\r\na=x\r\n".into();
        assert_eq!(sent_signal(&mut session), Some(Signal::OfferSdp(offer)));

        for peer in ["a", "z"] {
            signal(&mut session, peer, Signal::OfferSdp("call me".into()));
            signal(
                &mut session,
                peer,
                Signal::AnswerSdp("I am the relay".into()),
            );
        }
        assert_eq!(link_outputs(&mut session), []);
        signal(&mut session, "", Signal::AnswerSdp("theirs".into()));
        let sdp = "theirs".into();
        assert_eq!(link_outputs(&mut session), [Output::Answer { link, sdp }]);

        assert_eq!(session.listeners(), [link]);
        assert_eq!(session.gains().collect::<Vec<_>>(), [(70, Gains::FULL)]);
        session.set_speaking(false, &BTreeSet::from([70]));
        assert!(session.state().members["z"].speaking);
    }

    #[test]
    fn voice_ends_with_the_channel_and_comes_back_after_failure() {
        let mut session = relayed(None);
        session.set_voice(true);
        let before = session.state().relay.unwrap().id;
        session.link_connected(before);
        drain(&mut session);
        session.join("music");
        assert!(!session.state().in_voice, "nobody there expects them");
        let closed = Output::Close { link: before };
        assert_eq!(link_outputs(&mut session), [closed]);

        session.set_voice(true);
        let first = session.state().relay.unwrap().id;
        session.link_connected(first);
        drain(&mut session);
        session.link_failed(first);
        wait(&mut session, LINK_RETRY);
        let second = session.state().relay.unwrap().id;
        let call = Call::Relay { voices: 8 };
        assert_eq!(
            link_outputs(&mut session),
            [
                Output::Close { link: first },
                Output::Open { link: second, call }
            ]
        );
        session.set_voice(false);
        assert_eq!(link_outputs(&mut session), [Output::Close { link: second }]);
    }

    #[test]
    fn direct_voice_must_be_allowed() {
        let mut session = relayed(None);
        session.set_voice(true);
        // The server returns without its relay, perhaps to learn addresses.
        session.closed("lost");
        drain(&mut session);
        login(&mut session);
        enters(&mut session, "a");
        voice(&mut session, "a", true);
        signal(&mut session, "a", Signal::OfferSdp("theirs".into()));
        session.set_voice(true);
        assert!(!session.state().in_voice);
        let outputs = drain(&mut session);
        assert!(!outputs.iter().any(|it| matches!(it, Output::Open { .. })));
        let explained = |it: &Output| matches!(it, Output::Chat(chat) if matches!(&chat.entry, Entry::Notice(text) if text.contains("IP address")));
        assert_eq!(outputs.iter().filter(|it| explained(it)).count(), 2);

        session.allow_direct_voice(true);
        session.set_voice(true);
        assert!(session.state().in_voice);
        session.allow_direct_voice(false);
        assert!(!session.state().in_voice);
    }

    #[test]
    fn stuck_links_are_replaced_and_their_late_news_ignored() {
        let mut session = session(None);
        let first = call(&mut session, "z").unwrap();
        drain(&mut session);
        wait(&mut session, LINK_TIMEOUT);
        assert_eq!(link_outputs(&mut session), [Output::Close { link: first }]);
        wait(&mut session, LINK_RETRY);
        let second = session.state().members["z"].link.unwrap().id;
        assert_ne!(first, second);

        session.link_connected(first);
        session.link_failed(first);
        let phase = |session: &Session| session.state().members["z"].link_phase();
        assert_eq!(phase(&session), Some(LinkPhase::Connecting));
        session.link_connected(second);
        drain(&mut session);
        wait(&mut session, LINK_TIMEOUT);
        assert_eq!(phase(&session), Some(LinkPhase::Connected));
        assert_eq!(link_outputs(&mut session), []);
    }

    #[test]
    fn links_close_when_either_side_leaves() {
        let ways: [fn(&mut Session); 4] = [
            |session| session.set_voice(false),
            |session| voice(session, "z", false),
            |session| session.join("elsewhere"),
            |session| assert!(session.closed("lost").is_some()),
        ];
        for leave in ways {
            let mut session = session(None);
            let link = call(&mut session, "z").unwrap();
            drain(&mut session);
            leave(&mut session);
            assert_eq!(link_outputs(&mut session), [Output::Close { link }]);
        }
    }

    #[test]
    fn reconnecting_restores_channel_and_voice() {
        let mut session = session(None);
        session.set_voice(true);
        let delays = [(); 7].map(|()| session.closed("lost").unwrap());
        assert_eq!(delays[..2], [MIN_BACKOFF, MIN_BACKOFF * 2]);
        assert_eq!(delays[6], MAX_BACKOFF);

        drain(&mut session);
        login(&mut session);
        assert!(matches!(
            sent(&mut session)[..],
            [
                Body::ClientHello(_),
                Body::Subscribe(_),
                Body::VoicePublish(_)
            ]
        ));
        assert_eq!(session.closed("lost"), Some(MIN_BACKOFF));
    }

    #[test]
    fn others_hear_whether_the_microphone_is_off() {
        let mut session = session(None);
        let told = |session: &mut Session| -> Vec<bool> {
            let bodies = sent(session).into_iter();
            bodies
                .filter_map(|body| match body {
                    Body::VoicePublish(voice) => Some(voice.muted),
                    _ => None,
                })
                .collect()
        };
        session.set_muted(true);
        assert!(told(&mut session).is_empty());
        session.set_voice(true);
        session.set_muted(true);
        session.set_muted(false);
        assert_eq!(told(&mut session), [true, false]);
    }

    #[test]
    fn temporary_login_failures_keep_the_reconnect_backoff() {
        let mut session = Session::new(Identity::from_seed([7; 32]), None);
        for (code, delay) in [("not_saved", MIN_BACKOFF), ("internal", MIN_BACKOFF * 2)] {
            session.opened("ws://localhost:8080");
            let error = pb::Error {
                code: code.into(),
                message: "try later".into(),
            };
            receive(&mut session, Body::Error(error));
            assert!(matches!(session.state().status, Status::Offline(_)));
            assert_eq!(session.closed("closed"), Some(delay));
        }
    }

    #[test]
    fn a_refused_login_is_final() {
        let mut session = Session::new(Identity::from_seed([7; 32]), None);
        session.opened("ws://localhost:8080");
        let error = pb::Error {
            code: "untrusted_key".into(),
            message: "unknown key".into(),
        };
        receive(&mut session, Body::Error(error));
        assert_eq!(session.closed("closed"), None);
        let refused = Status::Refused("unknown key".into());
        assert_eq!(session.state().status, refused);
    }

    #[test]
    fn logins_name_the_server_that_was_dialed() {
        let mut session = Session::new(Identity::from_seed([7; 32]), None);
        session.set_pass(b"first".to_vec());
        session.opened("wss://Voice.example/");
        drain(&mut session);
        receive(&mut session, Body::ServerHello(pb::ServerHello::default()));
        let sent = sent(&mut session);
        let [Body::AuthProof(proof)] = &sent[..] else {
            panic!("{sent:?}");
        };
        assert_eq!(proof.address, "voice.example:443");
        assert_eq!(proof.pass.as_ref(), b"first");
    }

    #[test]
    fn passes_are_renewed_and_expired_ones_retried() {
        let mut session = session(None);
        drain(&mut session);
        session.set_pass(b"second".to_vec());
        assert!(matches!(&sent(&mut session)[..], [Body::PassRenewal(_)]));

        session.closed("lost");
        session.opened("ws://localhost:8080");
        let error = pb::Error {
            code: "pass_expired".into(),
            ..Default::default()
        };
        receive(&mut session, Body::Error(error));
        assert!(session.closed("closed").is_some());
    }

    #[test]
    fn volume_follows_distance_and_unknown_positions_are_silent() {
        let falloff = Falloff {
            near: 2.0,
            far: 20.0,
        };
        let mut session = session(Some(falloff));
        call(&mut session, "z");
        let gains = |session: &Session| session.gains().next().unwrap().1;
        session.set_pose(Pose::at([0.0; 3]));
        assert_eq!(gains(&session), Gains::SILENT);
        moves(&mut session, "z", 5.0, 1.0);
        assert!(gains(&session).right > 0.0);
        moves(&mut session, "z", 50.0, 1.0);
        assert_eq!(gains(&session), Gains::SILENT);
        // An impossible orientation discredits the position beside it.
        moves(&mut session, "z", 5.0, 0.0);
        assert_eq!(gains(&session), Gains::SILENT);
    }

    #[test]
    fn a_change_of_volume_keeps_the_link() {
        let mut session = session(None);
        let link = call(&mut session, "z");
        drain(&mut session);
        let quieter = pb::VoiceEvent {
            scope: "lobby".into(),
            participant_id: "z".into(),
            stream_id: "voice".into(),
            active: true,
            voice_id: 70,
            volume: Some(0.5),
            muted: false,
        };
        receive(&mut session, Body::VoiceEvent(quieter));
        assert_eq!(session.state().members["z"].link.map(|it| it.id), link);
        assert_eq!(session.gains().next().unwrap().1, Gains::FULL * 0.5);
        assert_eq!(link_outputs(&mut session), []);
    }

    #[test]
    fn remarks_grow_and_go_away() {
        let mut session = session(None);
        enters(&mut session, "z");
        let utter = |session: &mut Session, id, text: &str| {
            let event = pb::UtteranceEvent {
                scope: "lobby".into(),
                participant_id: "z".into(),
                utterance_id: id,
                text: text.into(),
                spoken: false,
                caption: None,
            };
            receive(session, Body::UtteranceEvent(event));
            let remark = session.state().members["z"].remark.clone();
            remark.unwrap().text
        };
        drain(&mut session);
        assert_eq!(utter(&mut session, 4, "good"), "good");
        assert_eq!(utter(&mut session, 4, "good morning"), "good morning");
        assert_eq!(utter(&mut session, 3, "late"), "good morning");
        assert_eq!(utter(&mut session, 5, "all"), "all");
        // Not part of the history.
        assert_eq!(drain(&mut session), []);
        wait(&mut session, REMARK + 3);
        assert_eq!(session.state().members["z"].remark, None);
    }

    #[test]
    fn poses_are_sent_once_per_change() {
        let mut session = session(None);
        drain(&mut session);
        session.set_pose(Pose::at([1.0; 3]));
        session.set_pose(Pose::at([2.0; 3]));
        wait(&mut session, 5);
        assert_eq!(sent(&mut session).len(), 1);
    }

    #[test]
    fn quick_messages_from_one_person_share_a_heading() {
        let said = |name: &str, minutes: i64| Entry::Message {
            name: name.into(),
            text: String::new(),
            timestamp_ms: minutes * 60_000,
            mentions: None,
            number: 0,
            user: [0; 32],
            missed_call: false,
            files: Vec::new(),
        };
        let first = said("ann", 0);
        assert!(said("ann", 4).continues(&first));
        assert!(!said("ann", 6).continues(&first));
        assert!(!said("bob", 1).continues(&first));
        assert!(!first.continues(&Entry::Notice("hi".into())));
    }

    #[test]
    fn text_cannot_carry_terminal_escapes() {
        let mut session = session(None);
        enters(&mut session, "z");
        drain(&mut session);
        let event = pb::TextEvent {
            scope: "lobby".into(),
            participant_id: "z".into(),
            text: "a\x1b[2J\nb".into(),
            ..Default::default()
        };
        receive(&mut session, Body::TextEvent(event));
        let expected = Chat {
            server: session.state().server.clone(),
            channel: "lobby".into(),
            entry: Entry::Message {
                name: "bbbbbbbb".into(),
                text: "a [2J\nb".into(),
                timestamp_ms: 0,
                mentions: None,
                number: 0,
                user: [0; 32],
                missed_call: false,
                files: Vec::new(),
            },
            earlier: false,
        };
        assert_eq!(drain(&mut session), [Output::Chat(expected)]);
    }

    #[test]
    fn erased_messages_go_away_and_reports_are_confirmed() {
        let mut session = session(None);
        drain(&mut session);
        let event = pb::TextEvent {
            scope: "lobby".into(),
            number: 7,
            erased: true,
            ..Default::default()
        };
        receive(&mut session, Body::TextEvent(event));
        let outputs = drain(&mut session);
        let [Output::Erase(erase)] = &outputs[..] else {
            panic!("{outputs:?}");
        };
        let server = session.state().server.clone();
        let said = |number, user| Entry::Message {
            name: "ann".into(),
            text: "hi".into(),
            timestamp_ms: 0,
            mentions: None,
            number,
            user: [user; 32],
            missed_call: false,
            files: Vec::new(),
        };
        assert!(erase.covers(&server, "lobby", &said(7, 1)));
        assert!(!erase.covers(&server, "lobby", &said(8, 1)));
        assert!(!erase.covers(&server, "music", &said(7, 1)));
        assert!(Erase::Author([1; 32]).covers("", "", &said(0, 1)));
        assert!(!Erase::Author([1; 32]).covers("", "", &said(0, 2)));

        session.report([2; 32], 7, "hi", &[], "rude");
        drain(&mut session);
        let id = session.last_id;
        let ack = Envelope::new(id, Body::Ack(pb::Ack::default()));
        session.received(&ack.encode_to_vec());
        let outputs = drain(&mut session);
        assert!(
            matches!(&outputs[..], [Output::Chat(Chat { entry: Entry::Notice(it), .. })]
                if it.starts_with("Reported")),
            "{outputs:?}"
        );
        session.received(&ack.encode_to_vec());
        assert_eq!(drain(&mut session), []);
    }

    #[test]
    fn mentions_stand_out_and_agents_are_not_their_person() {
        let mut session = session(None);
        let ready = pb::SessionReady {
            participant_id: ME.into(),
            user: vec![1; 32].into(),
            handle: "Ann".into(),
            ..Default::default()
        };
        receive(&mut session, Body::SessionReady(ready));
        enters(&mut session, "z");
        drain(&mut session);
        let mut says = |scope: &str, origin: &str, handle: &str, number, text: &str| {
            let event = pb::TextEvent {
                scope: scope.into(),
                origin: origin.into(),
                user: vec![1; 32].into(),
                handle: handle.into(),
                text: text.into(),
                number,
                ..Default::default()
            };
            receive(&mut session, Body::TextEvent(event));
            let shown = drain(&mut session).into_iter().find_map(|it| match it {
                Output::Chat(chat) => Some(chat.entry),
                _ => None,
            });
            let state = session.state().clone();
            let entry = shown.map(|entry| match entry {
                Entry::Message { name, mentions, .. } => (name, mentions),
                Entry::Notice(text) => (text, None),
            });
            (entry, state)
        };
        let ann = Some("Ann".to_string());
        for number in [0, 1] {
            let (entry, _) = says("lobby", "", "Ann/bot", number, "hi @ann");
            assert_eq!(entry, Some(("Ann/bot".into(), ann.clone())));
        }
        let (entry, state) = says("lobby", "", "Ann", 2, "I am @ann, not @ann/bot");
        assert_eq!(entry, Some((state.name, None)));

        let (_, state) = says("inbox/x", "lobby", "Bob", 0, "@ann");
        assert!(state.mentioned.is_empty());
        let (entry, state) = says("inbox/x", "music", "Bob", 0, "@ann");
        assert!(entry.is_none() && state.mentioned.contains("music"));
        session.join("music");
        assert!(session.state().mentioned.is_empty());
    }

    /// Kept messages with these numbers, which are also their texts.
    fn kept(numbers: std::ops::Range<u64>) -> Vec<pb::TextEvent> {
        let message = |number: u64| pb::TextEvent {
            scope: "lobby".into(),
            participant_id: "gone".into(),
            text: number.to_string(),
            number,
            user: vec![0xaa; 32].into(),
            alias: "Ann".into(),
            ..Default::default()
        };
        numbers.map(message).collect()
    }

    fn keeps(newest: u64) -> Body {
        Body::KeepEvent(pb::KeepEvent {
            scope: "lobby".into(),
            keep: true,
            newest,
            ..Default::default()
        })
    }

    #[test]
    fn private_messages_wait_for_the_current_retention_policy() {
        let mut session = session(None);
        session.grant = Some(Grant::default());
        let people = BTreeMap::from([([1; 32], "Ann".into()), ([2; 32], "Bob".into())]);
        let keys = |session: &mut Session| {
            std::iter::from_fn(|| session.poll())
                .filter(|out| matches!(out, Output::Keys { .. }))
                .count()
        };
        let letter = |text: &str| pb::Letter {
            text: text.into(),
            ..Default::default()
        };
        session.private(letter("one"), people.clone());
        assert_eq!(keys(&mut session), 0);
        receive(&mut session, keeps(0));
        assert_eq!(keys(&mut session), 1);
        assert_eq!(
            session.waiting.as_ref().unwrap().limit,
            Some(Limit::Forever)
        );
        session.keeps(&pb::KeepEvent::default());
        assert_eq!(
            session.waiting.as_ref().unwrap().limit,
            Some(Limit::Nothing)
        );
        assert_eq!(keys(&mut session), 0);

        session.waiting = None;
        session.leave_past();
        session.private(letter("two"), people);
        assert_eq!(keys(&mut session), 0);
        receive(&mut session, keeps(0));
        assert_eq!(keys(&mut session), 1);
    }

    fn history(messages: std::ops::Range<u64>, more: bool) -> Body {
        Body::History(pb::History {
            scope: "lobby".into(),
            messages: kept(messages),
            more,
        })
    }

    fn says(session: &mut Session, number: u64) {
        for event in kept(number..number + 1) {
            receive(session, Body::TextEvent(event));
        }
    }

    /// The numbers that were asked for, as after and before, and the messages
    /// to show, with a `^` if they go on top.
    fn past(session: &mut Session) -> (Vec<(u64, u64)>, String) {
        let (mut asked, mut shown) = (Vec::new(), Vec::new());
        for output in std::iter::from_fn(|| session.poll()) {
            match output {
                Output::Send(bytes) => {
                    let body = Envelope::decode(&bytes[..]).unwrap().body;
                    if let Some(Body::HistoryRequest(it)) = body {
                        asked.push((it.after, it.before));
                    }
                }
                Output::Chat(Chat {
                    entry: Entry::Message { text, .. },
                    earlier,
                    ..
                }) => shown.push(if earlier { format!("^{text}") } else { text }),
                _ => {}
            }
        }
        (asked, shown.join(" "))
    }

    #[test]
    fn newcomers_see_what_was_said_and_can_go_back() {
        let mut session = session(None);
        receive(&mut session, keeps(9));
        assert_eq!(session.state().earlier, Earlier::Loading);
        // What is new waits for what came before, and may come twice.
        says(&mut session, 10);
        says(&mut session, 11);
        assert_eq!(past(&mut session), (vec![(0, 0)], String::new()));
        receive(&mut session, history(8..11, true));
        assert_eq!(past(&mut session), (vec![], "^10 ^9 ^8 11".into()));
        assert_eq!(session.state().earlier, Earlier::More);

        session.load_earlier();
        session.load_earlier();
        says(&mut session, 12);
        assert_eq!(past(&mut session), (vec![(0, 8)], "12".into()));
        receive(&mut session, history(6..8, false));
        assert_eq!(past(&mut session), (vec![], "^7 ^6".into()));
        assert_eq!(session.state().earlier, Earlier::Nothing);
        session.load_earlier();
        assert_eq!(past(&mut session).0, []);
    }

    #[test]
    fn whoever_was_away_catches_up() {
        let mut session = session(None);
        receive(&mut session, keeps(0));
        says(&mut session, 5);
        assert_eq!(past(&mut session), (vec![], "5".into()));
        session.closed("lost");
        login(&mut session);
        receive(&mut session, keeps(8));
        says(&mut session, 9);
        receive(&mut session, history(6..8, true));
        assert_eq!(past(&mut session), (vec![(5, 0), (7, 0)], "6 7".into()));
        receive(&mut session, history(8..10, false));
        assert_eq!(past(&mut session), (vec![], "8 9".into()));

        // The same after looking at another channel.
        session.join("other");
        session.join("lobby");
        receive(&mut session, keeps(9));
        assert_eq!(past(&mut session), (vec![], String::new()));
    }

    #[test]
    fn the_limit_does_not_vanish_while_its_channel_loads() {
        let mut session = session(None);
        receive(&mut session, keeps(0));
        let shown = |session: &Session| {
            let keep = session.state().keep.unwrap();
            (keep.limit, keep.settled)
        };
        assert_eq!(shown(&session), (Limit::Forever, true));
        session.join("other");
        assert_eq!(shown(&session), (Limit::Forever, false));
        let nothing = pb::KeepEvent {
            scope: "other".into(),
            ..Default::default()
        };
        receive(&mut session, Body::KeepEvent(nothing));
        assert_eq!(shown(&session), (Limit::Nothing, true));
        session.join("lobby");
        assert_eq!(shown(&session), (Limit::Forever, false));
        session.closed("lost");
        login(&mut session);
        assert_eq!(shown(&session), (Limit::Forever, false));
    }

    #[test]
    fn a_failed_request_for_history_is_repeated() {
        let mut session = session(None);
        receive(&mut session, keeps(5));
        let error = Body::Error(pb::Error::default());
        let message = Envelope::new(session.last_id, error).encode_to_vec();
        session.received(&message);
        says(&mut session, 6);
        assert_eq!(past(&mut session), (vec![(0, 0)], String::new()));
        for _ in 0..HISTORY_RETRY {
            session.tick();
        }
        assert_eq!(past(&mut session), (vec![(0, 0)], String::new()));
        receive(&mut session, history(5..7, false));
        assert_eq!(past(&mut session), (vec![], "^6 ^5".into()));
    }

    #[test]
    fn nobody_in_the_history_passes_for_someone_present() {
        let mut session = session(None);
        let [event] = &kept(1..2)[..] else {
            panic!("one message");
        };
        assert_eq!(session.author(event), "Ann");
        session.set_alias("ann");
        assert_eq!(session.author(event), "Ann#aaaaaaaa");
        let event = pb::TextEvent {
            user: session.user.to_vec().into(),
            ..event.clone()
        };
        assert_eq!(session.author(&event), "ann");
    }

    #[test]
    fn people_who_share_an_alias_can_be_told_apart() {
        let mut session = Session::new(Identity::from_seed([7; 32]), None);
        session.set_alias(" Ann ");
        assert_eq!(session.state().name, "Ann");
        let present = |id: &str, key: u8, alias: &str, present| pb::PresenceEvent {
            scope: String::new(),
            participant_id: id.into(),
            present,
            user: vec![key; 32].into(),
            alias: alias.into(),
            ..Default::default()
        };
        session.presence(present("b", 0xbb, "Bob", true));
        session.presence(present("c", 0xcc, "ann", true));
        let own = identity::name(&session.identity.public_key());
        assert_eq!(session.state().name, format!("Ann#{own}"));
        assert_eq!(session.state().members["b"].name, "Bob");
        assert_eq!(session.state().members["c"].name, "ann#cccccccc");
        // The same person twice is no clash, and neither is nobody.
        session.presence(present("b2", 0xbb, "Bob", true));
        assert_eq!(session.state().members["b2"].name, "Bob");
        session.presence(present("c", 0xcc, "ann", false));
        assert_eq!(session.state().name, "Ann");
        session.presence(present("d", 0xdd, "", true));
        assert_eq!(session.state().members["d"].name, "dddddddd");
    }

    fn list(names: &[&str]) -> Body {
        let channels = names.iter().map(|name| pb::Channel {
            name: name.to_string(),
            ..Default::default()
        });
        Body::ChannelList(pb::ChannelList {
            channels: channels.collect(),
            ..Default::default()
        })
    }

    fn erased(session: &mut Session) -> Vec<String> {
        let outputs = drain(session).into_iter();
        let erased = outputs.filter_map(|output| match output {
            Output::Erase(Erase::Channel { channel, .. }) => Some(channel),
            _ => None,
        });
        erased.collect()
    }

    #[test]
    fn creating_a_channel_requires_server_support_and_never_edits_rules() {
        let mut session = session(None);
        session.state.is_owner = true;
        let creates = |session: &mut Session| {
            sent(session)
                .into_iter()
                .filter_map(|body| match body {
                    Body::ChannelSet(it) => Some(it),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        session.create_channel("side", true);
        assert!(creates(&mut session).is_empty());
        let Body::ChannelList(mut known) = list(&["lobby", "side"]) else {
            unreachable!()
        };
        known.can_create = true;
        known.channels[1].remembered = true;
        receive(&mut session, Body::ChannelList(known));
        session.create_channel("lobby", false);
        assert!(creates(&mut session).is_empty());
        session.create_channel("side", true);
        let requests = creates(&mut session);
        assert_eq!(requests.len(), 1);
        assert!(requests[0].create_only && requests[0].private && !requests[0].remove);
        assert_eq!(requests[0].name, "side");
    }

    #[test]
    fn guest_status_waits_for_each_connections_list_even_when_empty() {
        let mut session = Session::new(Identity::from_seed([7; 32]), None);
        login_with(&mut session, 8);
        assert!(!session.state().channels_ready);
        session.list_channels(pb::ChannelList {
            is_guest: true,
            ..Default::default()
        });
        assert!(session.state().channels_ready && session.state().is_guest);
        session.opened("wss://example.test");
        assert!(!session.state().channels_ready);
        session.list_channels(pb::ChannelList::default());
        assert!(session.state().channels_ready && !session.state().is_guest);
        session.follow(&Status::SignIn("https://accounts.test".into()));
        assert!(session.state().home_denied);
    }

    #[test]
    fn nobody_enters_a_channel_or_voice_by_connecting() {
        let mut session = Session::new(Identity::from_seed([7; 32]), None);
        login_with(&mut session, 8);
        receive(&mut session, list(&["lobby"]));
        session.set_voice(true);
        assert!(!session.state().in_voice);
        let entered = |sent: &[Body]| {
            let enters = |it: &Body| matches!(it, Body::Subscribe(_) | Body::VoicePublish(_));
            sent.iter().any(enters)
        };
        assert!(!entered(&sent(&mut session)));
        session.join("lobby");
        assert!(entered(&sent(&mut session)));
        // They can also leave the last one, and stay.
        session.join("");
        let left = |it: &Body| matches!(it, Body::Unsubscribe(it) if it.scope == "lobby");
        assert!(sent(&mut session).iter().any(left));
        assert!(session.state().is_online());
        assert_eq!(session.state().channel, "");
    }

    #[test]
    fn losing_a_shortcut_does_not_erase_the_channel() {
        let mut session = relayed(None);
        session.list_channels(pb::ChannelList {
            channels: vec![pb::Channel {
                name: "garden".into(),
                remembered: true,
                ..Default::default()
            }],
            ..Default::default()
        });
        session.state.mentioned.insert("garden".into());
        session.list_channels(pb::ChannelList {
            evicted_shortcut: "garden".into(),
            ..Default::default()
        });
        assert!(erased(&mut session).is_empty());
        assert!(session.state.mentioned.contains("garden"));
    }

    #[test]
    fn nothing_stays_of_channels_that_are_gone() {
        let mut session = relayed(None);
        receive(&mut session, list(&["lobby", "den", "attic"]));
        session.set_voice(true);
        drain(&mut session);
        receive(&mut session, list(&["lobby", "attic"]));
        assert_eq!(erased(&mut session), ["den"]);
        let gone = |scope: &str| {
            let scope = scope.into();
            Body::ChannelGone(pb::ChannelGone { scope })
        };
        receive(&mut session, gone("attic"));
        assert_eq!(session.state().channel, "lobby", "not in view");
        receive(&mut session, gone("lobby"));
        let state = session.state();
        assert!(state.channel.is_empty() && !state.in_voice && state.members.is_empty());
        assert!(state.tip.as_ref().unwrap().contains("#lobby"));
        assert_eq!(erased(&mut session), ["lobby"]);
        wait(&mut session, TIP + 1);
        assert_eq!(session.state().tip, None);

        // They lost it while they were away.
        session.join("attic");
        let requests = drain(&mut session).into_iter();
        let mut requests = requests.filter_map(|output| match output {
            Output::Send(bytes) => Envelope::decode(bytes.as_slice()).ok(),
            _ => None,
        });
        let entry = requests.find(|it| matches!(it.body, Some(Body::Subscribe(_))));
        let refused = pb::Error {
            code: "not_allowed".into(),
            message: "Invite required".into(),
        };
        let answer = Envelope::new(entry.unwrap().request_id, Body::Error(refused));
        session.received(&answer.encode_to_vec());
        receive(
            &mut session,
            Body::Error(pb::Error {
                code: "not_in_scope".into(),
                message: "subscribe to that scope first".into(),
            }),
        );
        assert_eq!(session.state().tip.as_deref(), Some("Invite required"));
        assert!(session.state().channel.is_empty());
        assert_eq!(erased(&mut session), ["attic"]);
    }

    #[test]
    fn whoever_invites_others_can_see_which_invites_are_open() {
        let mut session = relayed(None);
        let invite = |code: &str, channel: &str| pb::Invite {
            code: code.into(),
            channel: channel.into(),
            people: 1,
            ..Default::default()
        };
        let made = |invites: Vec<pb::Invite>| {
            Body::ChannelList(pb::ChannelList {
                invites,
                ..Default::default()
            })
        };
        receive(&mut session, Body::Invite(invite("ch-1", "den")));
        receive(
            &mut session,
            made(vec![invite("ch-1", "den"), invite("a", "")]),
        );
        let codes = |session: &Session, channel: &str| {
            let open = session.state().open_invites(channel).into_iter();
            open.map(|it| it.code).collect::<Vec<_>>()
        };
        assert_eq!(codes(&session, "den"), ["ch-1"]);
        assert_eq!(codes(&session, ""), ["a"]);
        assert!(session.state().invite.is_some());
        receive(&mut session, made(vec![invite("a", "")]));
        assert_eq!(session.state().invite, None, "it was used");
    }

    #[test]
    fn an_invite_to_a_channel_shows_what_it_leads_to_first() {
        let preview = || {
            Body::InvitePreview(pb::InvitePreview {
                code: "ch-1".into(),
                channel: "den".into(),
                guest: true,
                ..Default::default()
            })
        };
        let hello = || Body::ServerHello(pb::ServerHello::default());
        let accepts = |session: &mut Session| {
            let proofs = sent(session).into_iter();
            let mut proofs = proofs.filter_map(|body| match body {
                Body::AuthProof(proof) => Some((proof.invite, proof.accept_invite)),
                _ => None,
            });
            proofs.next().unwrap()
        };
        // Someone new to the server.
        let mut session = Session::new(Identity::from_seed([7; 32]), None);
        session.set_invite("ch-1".into());
        session.opened("ws://localhost:8080");
        receive(&mut session, hello());
        assert_eq!(accepts(&mut session), ("ch-1".into(), false));
        receive(&mut session, preview());
        let error = pb::Error {
            code: "confirm_invite".into(),
            ..Default::default()
        };
        receive(&mut session, Body::Error(error));
        assert_eq!(session.state().preview.as_ref().unwrap().channel, "den");
        assert!(!session.state().is_online());
        assert!(session.accept_invite(), "that takes another login");
        session.opened("ws://localhost:8080");
        receive(&mut session, hello());
        assert_eq!(accepts(&mut session), ("ch-1".into(), true));
        login(&mut session);
        receive(&mut session, list(&["den"]));
        assert_eq!(session.state().channel, "den");
        assert_eq!(session.state().preview, None);

        // Someone who is there already.
        let mut session = Session::new(Identity::from_seed([7; 32]), None);
        session.set_invite("ch-1".into());
        login(&mut session);
        let looks = |it: &Body| matches!(it, Body::InviteLook(it) if it.code == "ch-1");
        assert!(sent(&mut session).iter().any(looks));
        receive(&mut session, preview());
        receive(&mut session, list(&["den"]));
        assert_eq!(session.state().channel, "", "not before they accept");
        assert!(!session.accept_invite());
        let accepted = |it: &Body| matches!(it, Body::InviteAccept(it) if it.code == "ch-1");
        assert!(sent(&mut session).iter().any(accepted));
        receive(&mut session, list(&["den"]));
        assert_eq!(session.state().channel, "den");
    }

    #[test]
    fn a_conversation_waits_for_consent_and_closes_without() {
        use sha2::{Digest, Sha256};

        let (me, bob) = ([1; 32], [2; 32]);
        let mut session = Session::new(Identity::from_seed([7; 32]), None);
        session.accounts = "https://accounts.example".into();
        session.opened("ws://localhost:8080");
        let ready = pb::SessionReady {
            participant_id: ME.into(),
            user: me.to_vec().into(),
            handle: "Ann".into(),
            relayed_voices: 8,
            ..Default::default()
        };
        receive(&mut session, Body::SessionReady(ready));
        let person = |user: [u8; 32], handle: &str| pb::Person {
            user: user.to_vec().into(),
            handle: handle.into(),
        };
        // An agent takes part, so nothing is encrypted for people alone.
        let names = format!("{} {}-helper", "01".repeat(32), "02".repeat(32));
        let scope = format!("direct/{}", crate::hex(&Sha256::digest(names)));
        let direct = pb::Direct {
            scope: scope.clone(),
            people: vec![person(me, "Ann"), person(bob, "Bob/helper")],
            ..Default::default()
        };
        receive(&mut session, Body::Direct(direct));
        session.join(&scope);
        let (accounts, server) = session.ask_consent().unwrap();
        assert_eq!((accounts, &*server), (vec![me, bob], "localhost:8080"));
        assert!(session.ask_consent().is_none(), "one at a time");
        session.say("hi");
        session.set_voice(true);
        let writes = |it: &Body| matches!(it, Body::TextPublish(_));
        let talks = |it: &Body| matches!(it, Body::VoicePublish(_));
        let early = sent(&mut session);
        assert!(!early.iter().any(|it| writes(it) || talks(it)), "{early:?}");
        session.got_consent(Ok(vec![9]));
        let sent_now = sent(&mut session);
        let consent = sent_now
            .iter()
            .position(|it| matches!(it, Body::DirectConsent(_)));
        let first = sent_now.iter().position(|it| writes(it) || talks(it));
        assert!(consent.unwrap() < first.unwrap());
        assert!(
            sent_now.iter().any(writes) && sent_now.iter().any(talks),
            "{sent_now:?}"
        );

        wait(&mut session, CONSENT_RENEWAL);
        assert!(session.ask_consent().is_some());
        session.got_consent(Err("offline".into()));
        assert_eq!(session.state().closed, None, "the last one still holds");

        // Once they are no contacts, the user can only read.
        let mut contacts = Contacts {
            known: true,
            ..Default::default()
        };
        session.set_contacts(&contacts);
        let why = session.state().closed.clone().unwrap();
        assert!(why.contains("@Bob") && !session.state().in_voice, "{why}");
        drain(&mut session);
        session.say("still there?");
        assert!(!sent(&mut session).iter().any(writes));
        contacts.people.push(Contact {
            account: bob,
            handle: "Bob".into(),
            online: false,
        });
        session.set_contacts(&contacts);
        assert!(session.ask_consent().is_some());
        session.got_consent(Ok(vec![9]));
        assert_eq!(session.state().closed, None);
    }
}
