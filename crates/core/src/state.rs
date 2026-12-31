use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use beamspeak_voice::proximity::Pose;

use crate::files::{self, Sending};
use crate::session::Entry;

/// More would leave no room for the chat.
const MAX_CAPTIONS: usize = 3;
/// As many as fit above the keyboard of a phone.
const MAX_SUGGESTIONS: usize = 6;

/// Everything a user interface shows, apart from the chat history.
#[derive(Debug, Clone, PartialEq)]
pub struct State {
    /// The URL of the server.
    pub server: String,
    pub status: Status,
    /// Whether the user could get in with an invite. See
    /// [`crate::Client::use_invite`].
    pub needs_invite: bool,
    /// This connection's participant id. Empty until online.
    pub id: String,
    /// What to show: the alias, made unique in this channel, or else a part of
    /// the key.
    pub name: String,
    /// What the user wants to be called. May be empty.
    pub alias: String,
    /// What others can mention the user by. Empty for none.
    pub handle: String,
    /// Other channels in which someone mentioned the user since they were there.
    pub mentioned: BTreeSet<String>,
    /// The handles of those who wrote what is shown of this channel. They may be
    /// away.
    pub writers: BTreeSet<String>,
    /// The user's private conversations, by scope.
    pub directs: BTreeMap<String, Direct>,
    /// Whether the user can write to people in private here.
    pub has_directs: bool,
    /// Who the server takes the user for.
    pub user: [u8; 32],
    /// Whether they own the server.
    pub is_owner: bool,
    /// The service with their account. Empty without one.
    pub accounts: String,
    /// Whom the user has blocked, here or elsewhere, with their handles.
    pub blocked: BTreeMap<[u8; 32], String>,
    /// Whether the user may invite others to the whole server.
    pub can_invite: bool,
    /// The server supports creating a channel without changing an existing one.
    pub can_create_channel: bool,
    /// Whether they may manage who has access.
    pub can_manage: bool,
    /// The current connection has received its channel list and guest status.
    pub channels_ready: bool,
    /// The gateway refused access while showing another server.
    pub home_denied: bool,
    /// Whether they were only let into some channels.
    pub is_guest: bool,
    /// Whether others on this server can find the user by name.
    pub discoverable: bool,
    /// Those that the user may enter.
    pub channels: Vec<Channel>,
    /// What the user has to accept before an invite lets them into a channel.
    pub preview: Option<Preview>,
    /// Who may enter one of the channels, for owners who asked.
    pub access: Option<ChannelAccess>,
    /// What came of looking for people by name.
    pub found: Option<Vec<Contact>>,
    /// The user's contacts, at the service with their account.
    pub contacts: Contacts,
    /// Why the user cannot write or talk in this conversation, if they cannot.
    pub closed: Option<String>,
    /// Something to tell the user for a moment, wherever they look.
    pub tip: Option<String>,
    /// The one that the user just made, to send its link to others.
    pub invite: Option<OpenInvite>,
    /// Everyone with access to the server, for owners who asked.
    pub roster: Option<Roster>,
    /// The open invites that the user made, unless they own the server.
    pub made: Vec<OpenInvite>,
    /// Empty at home, where the user is in no channel.
    pub channel: String,
    /// What this channel keeps of what is said. `None` if it is not known, or
    /// if the server cannot keep anything.
    pub keep: Option<Keep>,
    /// Whether there is more to see from before.
    pub earlier: Earlier,
    /// The most bytes that a file may have which the user sends here. Zero if
    /// they cannot send any. See [`Self::check_file`].
    pub file_limit: u64,
    /// Their messages whose files are still on the way.
    pub sending: Vec<Sending>,
    /// What people may do on this server, for owners who look at the roster.
    pub rules: Option<Rules>,
    pub in_voice: bool,
    pub muted: bool,
    /// Who rings because the user calls them here, by their handles.
    pub calling: BTreeSet<String>,
    /// Calls that the user can answer, on any of the servers they have open.
    pub ringing: Vec<Ring>,
    /// The channels and conversations that the user wants no alerts of.
    pub silenced: BTreeSet<String>,
    pub speaking: bool,
    /// Whether to transcribe what the user says.
    pub captioning: bool,
    /// Why that does not work, if it does not.
    pub caption_problem: Option<String>,
    /// What the user said last, for a moment.
    pub remark: Option<Remark>,
    /// What the sound devices are doing, for display.
    pub audio: String,
    /// The connection to the server's voice relay, unless voice is direct.
    pub relay: Option<Link>,
    /// The second one to it, while the user shares or watches something.
    pub video: Option<Link>,
    /// Whether the user may share something here while in voice.
    pub can_share: bool,
    /// What people in the channel share, the user included. See
    /// [`Self::shown`].
    pub shares: Vec<Share>,
    /// Everyone else in voice or nearby in the channel, by participant id.
    /// Nobody learns who only reads.
    pub members: BTreeMap<String, Member>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Channel {
    pub name: String,
    /// Whether only those who were let in may enter.
    pub private: bool,
    /// Whether the user may let others in.
    pub can_invite: bool,
    /// Whether the user was let in themselves, and so can give that up.
    pub granted: bool,
    /// Listed only because this user opened it by name.
    pub remembered: bool,
}

/// What an invite to a channel leads to.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Preview {
    pub code: String,
    pub channel: String,
    /// Whether it shows what was said before.
    pub history: bool,
    /// Whether the user gets access to nothing else on the server.
    pub guest: bool,
    /// Whether the user can enter it already.
    pub known: bool,
}

impl Preview {
    pub fn title(&self) -> String {
        format!("You are invited to #{}", self.channel)
    }

    /// For the user to read before they accept.
    pub fn explain(&self) -> String {
        let scope = match (self.known, self.guest) {
            (true, _) => "You can enter this channel already.",
            (_, true) => "You can enter this channel only, and nothing else on this server.",
            _ => "It adds this channel to those that you can enter.",
        };
        let past = match self.history {
            true => "You can read everything that the channel has kept.",
            false => "You can read what is written from now on.",
        };
        format!("{scope} {past} Others see you once you write or join voice.")
    }
}

/// Who can let others in, apart from the owners.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Inviting {
    #[default]
    Owners,
    /// These users.
    Selected(BTreeSet<[u8; 32]>),
    Anyone,
}

impl Inviting {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Owners => "Owners only",
            Self::Selected(_) => "Selected members",
            Self::Anyone => "Any member",
        }
    }

    /// What to offer, given what is so now.
    pub fn choices(&self) -> [Self; 3] {
        let selected = match self {
            Self::Selected(users) => users.clone(),
            _ => BTreeSet::new(),
        };
        [Self::Owners, Self::Selected(selected), Self::Anyone]
    }

    /// Selects this user, or no longer.
    pub fn toggle(&mut self, user: [u8; 32]) {
        if let Self::Selected(users) = self
            && !users.remove(&user)
        {
            users.insert(user);
        }
    }
}

/// Who may do something on a server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Allowed {
    Nobody,
    /// Not guests of single channels.
    #[default]
    Members,
    Everyone,
}

impl Allowed {
    pub const CHOICES: [Self; 3] = [Self::Nobody, Self::Members, Self::Everyone];

    pub fn label(self) -> &'static str {
        match self {
            Self::Nobody => "Nobody",
            Self::Members => "Members",
            Self::Everyone => "Members and guests",
        }
    }
}

/// What the owners of a server let people do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rules {
    pub sharing: Allowed,
    pub files: Allowed,
    /// How much all files may take, and how much they do, in bytes.
    pub file_space: u64,
    pub file_space_used: u64,
}

impl Rules {
    /// How much space owners can choose from, with what to call it.
    pub fn spaces(&self) -> Vec<(u64, String)> {
        const GB: u64 = 1024 * 1024 * 1024;
        let mut spaces: Vec<_> = [1, 5, 10, 20, 50, 100].map(|it| it * GB).into();
        if !spaces.contains(&self.file_space) {
            spaces.push(self.file_space);
            spaces.sort_unstable();
        }
        let label = |space: u64| match space % GB {
            0 => format!("{} GB", space / GB),
            _ => files::file_size(space),
        };
        spaces.into_iter().map(|it| (it, label(it))).collect()
    }
}

/// Who may enter a channel.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ChannelAccess {
    pub name: String,
    pub private: bool,
    pub inviting: Inviting,
    /// Those who were let in here.
    pub people: Vec<Person>,
    pub invites: Vec<OpenInvite>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Contact {
    pub account: [u8; 32],
    pub handle: String,
    /// Whether they are online somewhere, if they share that.
    pub online: bool,
}

/// Those who may write to the user in private, and who wants to.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Contacts {
    /// Whether the account service has told yet.
    pub known: bool,
    /// Both accept each other.
    pub people: Vec<Contact>,
    /// Who waits for the user's answer.
    pub asking: Vec<Contact>,
    /// Whose answer the user waits for.
    pub asked: Vec<Contact>,
    pub blocked: Vec<Contact>,
    /// What to send to someone who may ask. Empty for none.
    pub link: String,
    /// Whether contacts see when the user is online.
    pub shares_status: bool,
    /// Whose link the user has opened, and its code.
    pub invited: Option<(Contact, String)>,
    /// Why the last thing that the user wanted did not work.
    pub problem: Option<String>,
}

/// What someone is to the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Relation {
    Stranger,
    Contact,
    Asking,
    Asked,
    Blocked,
}

impl Contacts {
    pub fn relation(&self, account: &[u8; 32]) -> Relation {
        let is_in = |list: &[Contact]| list.iter().any(|it| it.account == *account);
        match () {
            () if is_in(&self.people) => Relation::Contact,
            () if is_in(&self.asking) => Relation::Asking,
            () if is_in(&self.asked) => Relation::Asked,
            () if is_in(&self.blocked) => Relation::Blocked,
            () => Relation::Stranger,
        }
    }

    /// By their handle, or that of one of their agents.
    pub fn find(&self, handle: &str) -> Option<&Contact> {
        let name = handle.split('/').next()?;
        let mut people = self.people.iter();
        people.find(|it| it.handle.eq_ignore_ascii_case(name))
    }
}

/// Someone calls the user.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Ring {
    /// The URL of the server.
    pub server: String,
    pub scope: String,
    /// Tells it apart from other calls in this conversation.
    pub id: String,
    /// The handle of the caller.
    pub from: String,
    pub user: [u8; 32],
    /// Who else is in the conversation.
    pub with: Vec<String>,
    /// Whether to show it without a sound, as the user silenced this.
    pub quiet: bool,
    /// When it stops by itself, in Unix time.
    pub expires_ms: i64,
}

impl Ring {
    pub fn title(&self) -> String {
        match &self.with[..] {
            [] => format!("{} is calling", self.from),
            with => format!("{} is calling you and {}", self.from, with.join(", ")),
        }
    }
}

/// A private conversation.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Direct {
    /// The handles of everyone but the user.
    pub people: Vec<String>,
    /// Account ids and handles, including the user, to verify the audience.
    pub participants: Vec<([u8; 32], String)>,
    /// The number of the latest message, and of the latest that the user read.
    pub newest: u64,
    pub read: u64,
    /// Whether there is something new that nobody keeps.
    pub fresh: bool,
    /// Which of the people are in voice there.
    pub talking: Vec<String>,
}

impl Direct {
    pub fn name(&self) -> String {
        self.people.join(", ")
    }

    pub fn is_unread(&self) -> bool {
        self.fresh || self.newest > self.read
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Keep {
    pub limit: Limit,
    /// Whether the user may change it.
    pub writable: bool,
    /// Whether the server has said so since the user came. Until then it is what
    /// was last known, so that nothing has to vanish for a moment.
    pub settled: bool,
}

/// How long a channel keeps messages. Shorter ones are less.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Limit {
    /// They reach only those who are there.
    Nothing,
    Seconds(u64),
    Forever,
}

const MINUTE_SECONDS: u64 = 60;
const HOUR_SECONDS: u64 = 60 * MINUTE_SECONDS;
const DAY_SECONDS: u64 = 24 * HOUR_SECONDS;

impl Limit {
    /// What to offer.
    pub const CHOICES: [Self; 6] = [
        Self::Nothing,
        Self::Seconds(DAY_SECONDS),
        Self::Seconds(7 * DAY_SECONDS),
        Self::Seconds(30 * DAY_SECONDS),
        Self::Seconds(365 * DAY_SECONDS),
        Self::Forever,
    ];

    pub fn label(self) -> String {
        match self {
            Self::Nothing => "Not kept".into(),
            Self::Seconds(seconds) => format!("Kept for {}", span(seconds)),
            Self::Forever => "Kept for good".into(),
        }
    }

    /// For everyone there when it changes.
    pub(crate) fn news(self) -> String {
        match self {
            Self::Nothing => "messages here are no longer kept".into(),
            Self::Seconds(seconds) => format!("messages here are now kept for {}", span(seconds)),
            Self::Forever => "messages here are now kept for good".into(),
        }
    }
}

/// In the largest unit that fits exactly.
fn span(seconds: u64) -> String {
    let units = [
        (DAY_SECONDS, "day"),
        (HOUR_SECONDS, "hour"),
        (MINUTE_SECONDS, "minute"),
        (1, "second"),
    ];
    let unit = units
        .iter()
        .find(|(length, _)| seconds.is_multiple_of(*length));
    let (length, name) = unit.unwrap_or(&units[3]);
    match seconds / length {
        1 => format!("1 {name}"),
        n => format!("{n} {name}s"),
    }
}

/// Messages from before those that are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Earlier {
    #[default]
    Nothing,
    /// See [`crate::Client::load_earlier`].
    More,
    Loading,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Connecting,
    Online,
    /// Disconnected for this reason, and trying again.
    Offline(String),
    /// Turned away for this reason. Trying again would not help.
    Refused(String),
    /// The user has to sign in at this service first.
    SignIn(String),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Member {
    /// As in [`State::name`].
    pub name: String,
    pub alias: String,
    /// What to mention them by. Empty for none.
    pub handle: String,
    /// Their account, or else their public key. Stays the same everywhere.
    pub user: [u8; 32],
    /// Whether the user has blocked them.
    pub blocked: bool,
    pub pose: Option<Pose>,
    /// Whether they are looking at their phone.
    pub on_phone: bool,
    pub in_voice: bool,
    /// Whether their microphone is off, if they are in voice.
    pub muted: bool,
    pub speaking: bool,
    /// How loud they should be, if not fully.
    pub volume: Option<f32>,
    /// What they said last, for a moment.
    pub remark: Option<Remark>,
    /// The relay's number for them.
    pub voice_id: u32,
    /// The connection to them, if voice is direct.
    pub link: Option<Link>,
}

/// Who may use a server.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Roster {
    /// The owners first, then by name.
    pub people: Vec<Person>,
    /// The latest first.
    pub invites: Vec<OpenInvite>,
    /// Who can invite others to the whole server.
    pub inviting: Inviting,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Person {
    pub user: [u8; 32],
    /// The alias they used last, as in [`State::name`].
    pub name: String,
    pub is_owner: bool,
    pub is_me: bool,
    /// Whether they were only let into some channels.
    pub is_guest: bool,
    /// Empty for none.
    pub handle: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct OpenInvite {
    pub code: String,
    /// What to send to others.
    pub link: String,
    /// In Unix time.
    pub expires_ms: u64,
    /// How many it still lets in.
    pub people: u32,
    /// The only channel that it is for. Empty for the whole server.
    pub channel: String,
    /// Whether it shows what was said there before.
    pub history: bool,
}

impl Person {
    /// One line about them.
    pub fn note(&self) -> &'static str {
        match (self.is_owner, self.is_guest) {
            (true, _) => "Owner",
            (_, true) => "Guest in some channels",
            _ => "Member",
        }
    }
}

/// In milliseconds.
const HOUR: u64 = 60 * 60 * 1000;

impl OpenInvite {
    /// Whether it expires within a day.
    pub fn ends_soon(&self, now_ms: u64) -> bool {
        self.expires_ms < now_ms + 24 * HOUR
    }

    /// What to do with the link.
    pub fn instructions(&self) -> String {
        let who = match self.people {
            1 => "Send this link to one person. It works once, within 7 days.".into(),
            n => format!("Send this link to up to {n} people. It works within 7 days."),
        };
        let channel = &self.channel;
        let scope = match (channel.as_str(), self.history) {
            ("", _) => "It leads to this server, not to its private channels.".into(),
            (_, true) => {
                format!("It leads to #{channel} only, with everything that is kept there.")
            }
            (_, false) => format!("It leads to #{channel} only, from the moment they accept."),
        };
        format!("{who} {scope}")
    }

    pub fn note(&self, now_ms: u64) -> String {
        let expires = match self.people {
            1 => "Expires".into(),
            n => format!("For {n} more people, expires"),
        };
        let plural = |n, unit| match n {
            1 => format!("{expires} in 1 {unit}"),
            n => format!("{expires} in {n} {unit}s"),
        };
        match self.expires_ms.saturating_sub(now_ms).div_ceil(HOUR) {
            hours @ 0..48 => plural(hours.max(1), "hour"),
            // Rounded, as a new one has a little less than seven.
            hours => plural((hours + 12) / 24, "day"),
        }
    }
}

/// Someone whom the user may want to mention.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub handle: String,
    /// As in [`State::name`].
    pub name: String,
}

/// Something said, for as long as it takes to read.
#[derive(Debug, Clone, PartialEq)]
pub struct Remark {
    pub text: String,
    /// Transcribed rather than typed.
    pub spoken: bool,
    /// Also in the chat history.
    pub kept: bool,
    pub(crate) id: u64,
    /// The session tick at which it goes away.
    pub(crate) until: u64,
}

/// A screen, a window or a camera that someone in voice shows others.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Share {
    /// Marks its packets from the relay. Zero for the user's own until the
    /// server knows of it.
    pub number: u32,
    /// Their participant id.
    pub sharer: String,
    /// Where it goes in the connection, if it is the user's own.
    pub place: Option<usize>,
    pub kind: ShareKind,
    pub sound: bool,
    /// How large the user watches it, if at all.
    pub watching: Option<ShareSize>,
    /// The participant ids of whoever watches it, if it is the user's own.
    pub watchers: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShareKind {
    Screen,
    Window,
    Camera,
}

impl ShareKind {
    fn label(self) -> &'static str {
        match self {
            Self::Screen => "a screen",
            Self::Window => "a window",
            Self::Camera => "a camera",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShareSize {
    /// For previews, without sound.
    Small,
    Full,
}

/// A voice connection, to the relay or to one member.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Link {
    /// Never reused, so news about a replaced link can be told apart.
    pub id: u64,
    pub phase: LinkPhase,
    /// The session tick at which this phase began.
    pub(crate) since: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkPhase {
    Connecting,
    Connected,
    Failed,
}

/// Whether this is a private conversation rather than a channel.
pub fn is_direct(channel: &str) -> bool {
    channel.starts_with("direct/")
}

impl State {
    /// The open invites to one of the channels, or to the server if that is
    /// empty, as far as the user may cancel them.
    pub fn open_invites(&self, channel: &str) -> Vec<OpenInvite> {
        if !self.is_owner {
            let mut made = self.made.clone();
            made.retain(|it| it.channel == channel);
            return made;
        }
        let access = self.access.as_ref().filter(|it| it.name == channel);
        match channel {
            "" => self.roster.as_ref().map(|it| it.invites.clone()),
            _ => access.map(|it| it.invites.clone()),
        }
        .unwrap_or_default()
    }

    /// How the next message in a conversation will be sent.
    pub fn privacy(&self) -> &'static str {
        use crate::letters::Audience;
        let Some(direct) = self.directs.get(&self.channel) else {
            return "";
        };
        if self.closed.is_some() {
            return "Read only";
        }
        match direct.audience(&self.channel, &self.user, &self.handle) {
            Some(Audience::Agents(_)) => "Server can read messages",
            Some(Audience::People(_)) => "End-to-end encrypted",
            None if self.is_online() => "Cannot verify recipients",
            None => "",
        }
    }

    pub fn can_call(&self) -> bool {
        self.closed.is_none()
            && self
                .directs
                .get(&self.channel)
                .is_some_and(|it| it.people.iter().any(|name| !name.contains('/')))
    }

    /// The channel in view, as far as the server lists it.
    pub fn listed_channel(&self) -> Option<&Channel> {
        self.channels.iter().find(|it| it.name == self.channel)
    }

    /// What to call the current channel or conversation.
    pub fn title(&self) -> String {
        match self.directs.get(&self.channel) {
            Some(direct) => direct.name(),
            None if is_direct(&self.channel) => String::new(),
            None => self.channel.clone(),
        }
    }

    /// Whether this is someone whom the user can block or report.
    pub fn is_other(&self, user: &[u8; 32]) -> bool {
        *user != [0; 32] && *user != self.user
    }

    /// What others share, other than whom the user has blocked.
    pub fn shown(&self) -> impl Iterator<Item = (&Share, &Member)> {
        let shares = self.shares.iter().filter(|it| it.place.is_none());
        let shares = shares.filter_map(|it| Some((it, self.members.get(&it.sharer)?)));
        shares.filter(|(_, sharer)| !sharer.blocked)
    }

    /// The server and channel where the user is in voice.
    pub fn voice_place(&self) -> Option<(String, String)> {
        let place = || (self.server.clone(), self.channel.clone());
        self.in_voice.then(place)
    }

    /// What the user shares.
    pub fn sharing(&self) -> impl Iterator<Item = &Share> {
        self.shares.iter().filter(|it| it.place.is_some())
    }

    /// Says what it is and whose.
    pub fn share_title(&self, share: &Share) -> String {
        let label = share.kind.label();
        match self.members.get(&share.sharer) {
            Some(sharer) if share.place.is_none() => format!("{} shares {label}", sharer.name),
            _ => format!("You share {label}"),
        }
    }

    /// Says who watches what the user shares.
    pub fn share_audience(&self, share: &Share) -> String {
        let watchers = share.watchers.iter();
        let names = watchers.filter_map(|it| Some(self.members.get(it)?.name.as_str()));
        match &names.collect::<Vec<_>>()[..] {
            [] => "Nobody watches yet".into(),
            [one] => format!("{one} watches"),
            all => format!("{} watch", all.join(", ")),
        }
    }

    /// Whether the user can send a file of this size here, or why not.
    pub fn check_file(&self, name: &str, size: u64) -> Result<(), String> {
        files::check(name, size, self.file_limit)
    }

    /// Whether the user may erase this message in the channel in view.
    pub fn may_erase(&self, entry: &Entry) -> bool {
        let Entry::Message { number, user, .. } = entry else {
            return false;
        };
        let owns = self.is_owner && !is_direct(&self.channel);
        *number > 0 && (*user == self.user || owns)
    }

    /// The conversations in the order to list them: whatever wants attention
    /// first, then by name.
    pub fn listed_directs(&self) -> Vec<(&String, &Direct)> {
        let mut directs: Vec<_> = self.directs.iter().collect();
        directs.sort_by_cached_key(|(_, it)| {
            let calm = it.talking.is_empty() && !it.is_unread();
            (calm, it.name().to_lowercase())
        });
        directs
    }

    /// Whether the user is let in, or will be once there is a connection.
    pub fn is_admitted(&self) -> bool {
        !matches!(self.status, Status::Refused(_) | Status::SignIn(_))
    }

    pub fn is_online(&self) -> bool {
        self.status == Status::Online
    }

    /// Whether the connection is being made.
    pub fn is_waiting(&self) -> bool {
        matches!(self.status, Status::Connecting | Status::Offline(_))
    }

    /// Whether voice is being connected.
    pub fn is_voice_waiting(&self) -> bool {
        let phase = self.relay.map(|link| link.phase);
        self.in_voice && phase == Some(LinkPhase::Connecting)
    }

    /// The user, as others see them.
    pub fn me(&self) -> Member {
        Member {
            name: self.name.clone(),
            in_voice: self.in_voice,
            muted: self.muted,
            speaking: self.speaking,
            remark: self.remark.clone(),
            link: self.relay,
            ..Default::default()
        }
    }

    /// Whom the user may mean who has typed this much of a mention, best first.
    pub fn suggest(&self, typed: &str) -> Vec<Suggestion> {
        let here = self.members.values().map(|it| (&it.handle, &it.name));
        let away = self.writers.iter().map(|handle| (handle, handle));
        let typed = typed.to_lowercase();
        let mut known = BTreeMap::new();
        for (handle, name) in here.chain(away) {
            let own = handle.eq_ignore_ascii_case(&self.handle);
            if handle.is_empty() || own || known.contains_key(&handle.to_lowercase()) {
                continue;
            }
            let begins = |text: &str| text.to_lowercase().starts_with(&typed);
            let agent = handle.split_once('/').map_or("", |(_, agent)| agent);
            let rank = match () {
                () if begins(handle) => 0,
                () if begins(agent) || begins(name) => 1,
                () => continue,
            };
            let suggestion = Suggestion {
                handle: handle.clone(),
                name: name.clone(),
            };
            known.insert(handle.to_lowercase(), (rank, suggestion));
        }
        let mut found: Vec<_> = known.into_values().collect();
        found.sort_by_key(|(rank, _)| *rank);
        let found: Vec<_> = found.into_iter().map(|(_, it)| it).collect();
        match &found[..] {
            // Nothing is left to complete.
            [only] if only.handle.to_lowercase() == typed => Vec::new(),
            _ => found.into_iter().take(MAX_SUGGESTIONS).collect(),
        }
    }

    /// Everyone to be seen in the channel, under headings, those in voice first.
    pub fn groups(&self) -> Vec<(&'static str, Vec<Member>)> {
        let mut me = self.me();
        me.name.push_str(YOU);
        let me = Some(me).filter(|it| it.in_voice);
        let everyone = me.into_iter().chain(self.members.values().cloned());
        let (talking, near) = everyone.partition(|member| member.in_voice);
        let mut groups = vec![("In voice", talking), ("Nearby", near)];
        groups.retain(|(_, members): &(_, Vec<_>)| !members.is_empty());
        groups
    }

    /// Who just said something that is not in the chat, the latest last.
    pub fn captions(&self) -> Vec<(&str, &Remark)> {
        let others = self.members.values().map(|it| (&*it.name, &it.remark));
        let everyone = others.chain([(&*self.name, &self.remark)]);
        let said = everyone.filter_map(|(name, remark)| Some((name, remark.as_ref()?)));
        let mut said: Vec<_> = said.filter(|(_, remark)| !remark.kept).collect();
        said.sort_by_key(|(_, remark)| remark.until);
        said.split_off(said.len().saturating_sub(MAX_CAPTIONS))
    }

    /// One line about voice in this channel.
    pub fn voice_summary(&self) -> String {
        if self.in_voice {
            return match self.relay.map(|link| link.phase) {
                Some(LinkPhase::Connecting) => "connecting voice".into(),
                Some(LinkPhase::Failed) => {
                    "voice is blocked by this network or browser, trying again".into()
                }
                _ if !self.calling.is_empty() => {
                    let calling: Vec<_> = self.calling.iter().map(String::as_str).collect();
                    format!("calling {}", calling.join(", "))
                }
                Some(LinkPhase::Connected) | None => match &self.caption_problem {
                    Some(problem) => format!("no captions: {problem}"),
                    None => self.audio.clone(),
                },
            };
        }
        self.voice_count()
    }

    pub fn voice_count(&self) -> String {
        let others = self.members.values().filter(|it| it.in_voice).count();
        match others + usize::from(self.in_voice) {
            0 => "Nobody is in voice".into(),
            1 => "1 person is in voice".into(),
            n => format!("{n} people are in voice"),
        }
    }

    /// How many others in voice there is a connection to.
    pub fn voices_connected(&self) -> usize {
        let connected =
            |link: Option<Link>| link.map(|link| link.phase) == Some(LinkPhase::Connected);
        let others = self.members.values().filter(|member| member.in_voice);
        others
            .filter(|member| connected(member.link) || connected(self.relay))
            .count()
    }
}

impl Member {
    pub fn link_phase(&self) -> Option<LinkPhase> {
        self.link.map(|link| link.phase)
    }
}

impl Status {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Connecting => "Connecting",
            Self::Online => "Connected",
            Self::Offline(_) => "Reconnecting",
            Self::Refused(_) => "Refused",
            Self::SignIn(_) => "Signed out",
        }
    }

    /// Explains why nothing is happening, if that is so.
    pub fn trouble(&self) -> Option<String> {
        match self {
            Self::Connecting | Self::Online => None,
            Self::Offline(reason) => Some(format!("No connection. Trying again. ({reason})")),
            Self::Refused(reason) => Some(format!("The server turned you away: {reason}")),
            Self::SignIn(_) => Some("Sign in to continue.".into()),
        }
    }
}

/// The hue, from 0 to 1, that goes with a name.
pub fn name_hue(name: &str) -> f32 {
    (name_seed(name) >> 8) as f32 / (u32::MAX >> 8) as f32
}

/// How many dots wide and high the pattern of a name is.
pub const NAME_DOTS: usize = 5;

/// The dots that stand for a name, by row. Left and right mirror each other.
pub fn name_dots(name: &str) -> [[bool; NAME_DOTS]; NAME_DOTS] {
    const WIDTH: usize = NAME_DOTS.div_ceil(2);
    const HALF: u32 = (1 << (WIDTH * NAME_DOTS)) - 1;
    let mut seed = scramble(name_seed(name));
    // Neither almost empty nor almost full.
    while !(6..=10).contains(&(seed & HALF).count_ones()) {
        seed = scramble(seed);
    }
    let lit = |row, column: usize| {
        let column = column.min(NAME_DOTS - 1 - column);
        seed >> (row * WIDTH + column) & 1 == 1
    };
    std::array::from_fn(|row| std::array::from_fn(|column| lit(row, column)))
}

/// Added to the user's own name in lists.
const YOU: &str = " (you)";

fn name_seed(name: &str) -> u32 {
    let name = name.strip_suffix(YOU).unwrap_or(name);
    scramble(name.bytes().fold(0x811c_9dc5, |seed, byte| {
        (seed ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    }))
}

fn scramble(seed: u32) -> u32 {
    let seed = (seed ^ seed >> 16).wrapping_mul(0x7feb_352d);
    let seed = (seed ^ seed >> 15).wrapping_mul(0x846c_a68b);
    (seed ^ seed >> 16).wrapping_add(0x9e37_79b9)
}

/// How bright a dot is in a line of dots that shows activity. `at` is its
/// place in the line, from 0 to 1.
pub fn glint(at: f32, seconds: f32) -> f32 {
    const SWEEP: f32 = 1.4;
    const BAND: f32 = 0.3;
    let middle = (seconds / SWEEP).fract() * (1.0 + 2.0 * BAND) - BAND;
    0.25 + 0.75 * (1.0 - (at - middle).abs() / BAND).max(0.0)
}

/// How high, from 0 to 1, a column of dots is that shows someone talking.
pub fn voice_level(column: usize, seconds: f32) -> f32 {
    let column = column as f32;
    let wave = (seconds * (7.0 + 1.7 * column) + 2.1 * column).sin();
    0.65 + 0.35 * wave
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Connecting => write!(f, "connecting"),
            Self::Online => write!(f, "connected"),
            Self::Offline(reason) => write!(f, "reconnecting ({reason})"),
            Self::Refused(reason) => write!(f, "refused ({reason})"),
            Self::SignIn(accounts) => write!(f, "signed out ({accounts})"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Identity, Session};

    #[test]
    fn people_in_voice_come_first_and_empty_groups_are_left_out() {
        let session = Session::new(Identity::from_seed([7; 32]), None);
        let mut state = session.state().clone();
        let summary = |state: &State| -> Vec<(&str, Vec<String>)> {
            let names = |members: Vec<Member>| members.into_iter().map(|m| m.name).collect();
            let groups = state.groups().into_iter();
            groups
                .map(|(name, members)| (name, names(members)))
                .collect()
        };
        assert_eq!(summary(&state), [], "nobody has to learn who reads");

        let talking = Member {
            name: "ann".into(),
            in_voice: true,
            ..Default::default()
        };
        state.members.insert("z".into(), talking);
        let ann = "ann".to_string();
        assert_eq!(summary(&state), [("In voice", vec![ann.clone()])]);
        state.in_voice = true;
        let me = format!("{} (you)", state.name);
        assert_eq!(summary(&state), [("In voice", vec![me, ann])]);
        assert_eq!(state.voice_count(), "2 people are in voice");
    }

    #[test]
    fn names_have_a_look_of_their_own() {
        let names = [
            "ann", "Ann", "bob", "Randy47", "Zoe", "rfhold", "3fa1c2d4", "",
        ];
        let looks = names.map(|name| (name_dots(name), (name_hue(name) * 360.) as u32));
        for (index, (dots, hue)) in looks.iter().enumerate() {
            assert!(dots.iter().all(|row| row[0] == row[4] && row[1] == row[3]));
            assert!(
                looks[..index]
                    .iter()
                    .all(|other| other.0 != *dots && other.1 != *hue)
            );
        }
        assert_eq!(name_dots("ann (you)"), looks[0].0);
    }

    #[test]
    fn limits_are_easy_to_read() {
        let labels = Limit::CHOICES.map(Limit::label);
        assert_eq!(labels[1], "Kept for 1 day");
        assert_eq!(labels[2], "Kept for 7 days");
        assert_eq!(Limit::Seconds(5400).label(), "Kept for 90 minutes");
        assert_eq!(Limit::Seconds(61).label(), "Kept for 61 seconds");
    }

    #[test]
    fn invites_say_how_long_they_last() {
        let invite = |hours: f64| OpenInvite {
            expires_ms: (hours * 3_600_000.) as u64,
            people: 1,
            ..Default::default()
        };
        let day = 24.;
        assert_eq!(invite(7. * day).note(1000), "Expires in 7 days");
        assert_eq!(invite(2.1 * day).note(0), "Expires in 2 days");
        assert_eq!(invite(30.).note(0), "Expires in 30 hours");
        assert_eq!(invite(0.2).note(0), "Expires in 1 hour");
        let party = OpenInvite {
            people: 5,
            ..invite(48.)
        };
        assert_eq!(party.note(0), "For 5 more people, expires in 2 days");
    }
}
