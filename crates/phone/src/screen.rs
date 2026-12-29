//! Everything that an app draws, apart from the messages.

use beamspeak_core::{Contact, Earlier, Member, State, Status, hex, name_dots, name_hue};

use crate::files::Sending;
use crate::log::known;
use crate::shares::{Share, shares};

#[derive(Debug, Clone, PartialEq, Default, uniffi::Record)]
pub struct Screen {
    /// Whether the user has chosen a server.
    pub connected: bool,
    /// Its URL.
    pub home: String,
    /// The servers used before, the last one first.
    pub recent: Vec<String>,
    pub alias: String,
    pub online: bool,
    /// Whether the connection is being made.
    pub waiting: bool,
    pub status: String,
    /// Why nothing is happening, if that is so.
    pub trouble: Option<String>,
    /// Whether to offer [`crate::Phone::sign_in_link`].
    pub needs_sign_in: bool,
    /// Whether the user could get in with an invite, for
    /// [`crate::Phone::open_link`].
    pub needs_invite: bool,
    /// Something to tell the user for a moment.
    pub tip: Option<String>,
    /// What an invite leads to. The user has to accept or decline it before
    /// anything else.
    pub preview: Option<Invitation>,
    /// Whether to draw the first page rather than messages.
    pub at_home: bool,
    /// What to call that page.
    pub home_title: String,
    pub book: Book,
    /// Whether the user was only let into some channels of the server in view.
    pub is_guest: bool,
    pub is_owner: bool,
    /// The servers to choose from, the home first.
    pub sites: Vec<Site>,
    pub has_directs: bool,
    /// Private ones.
    pub conversations: Vec<Conversation>,
    /// Where the messages in view are.
    pub place: Place,
    /// Whether they can send files there. See [`crate::Phone::check_file`].
    pub can_attach: bool,
    /// The user's messages there whose files are on their way.
    pub sending: Vec<Sending>,
    /// Everyone in voice or nearby there. Nobody learns who only reads.
    pub groups: Vec<Group>,
    pub voice_count: String,
    /// Whether there are older messages to load, and whether they are coming.
    pub has_earlier: bool,
    pub loading_earlier: bool,
    /// Whether the user can turn notifications of that place off, and whether
    /// they did.
    pub can_silence: bool,
    pub silenced: bool,
    /// How long messages stay there. Empty if that is not known.
    pub keep: String,
    pub voice: Voice,
    /// Whether the user can show others something where they are in voice, for
    /// [`crate::Phone::share`].
    pub can_share: bool,
    /// What people there show each other.
    pub shares: Vec<Share>,
    /// Calls that the user can answer, wherever they are.
    pub ringing: Vec<Ringing>,
    /// What was just said aloud, the latest last.
    pub captions: Vec<Caption>,
    /// The page that deletes the user's account, if they have one.
    pub delete_account_link: Option<String>,
    /// Whether the user may invite others to the whole server.
    pub can_invite: bool,
    /// A new one to send to others.
    pub invite: Option<Invite>,
    /// Changes whenever [`crate::Phone::log`] does.
    pub log_version: u64,
}

#[derive(Debug, Clone, PartialEq, Default, uniffi::Record)]
pub struct Invitation {
    pub title: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Default, uniffi::Record)]
pub struct Invite {
    pub link: String,
    pub note: String,
    /// The only one that it is for. Empty for the whole server.
    pub channel: String,
}

/// A call, for [`crate::Phone::answer`] and [`crate::Phone::decline`].
#[derive(Debug, Clone, PartialEq, Default, uniffi::Record)]
pub struct Ringing {
    /// Tells it apart from all others.
    pub id: String,
    pub server: String,
    pub scope: String,
    /// The handle of the caller.
    pub name: String,
    /// Says who calls whom.
    pub title: String,
    /// Whether to show it without a sound.
    pub quiet: bool,
}

/// Who may write to the user in private, and who wants to.
#[derive(Debug, Clone, PartialEq, Default, uniffi::Record)]
pub struct Book {
    /// Whether the user has an account, and so can have contacts.
    pub available: bool,
    /// Whether the account service has told yet.
    pub known: bool,
    pub people: Vec<Face>,
    /// Who waits for the user's answer.
    pub asking: Vec<Face>,
    /// Whose answer the user waits for.
    pub asked: Vec<Face>,
    /// Whom the user has blocked, here or on other servers.
    pub blocked: Vec<Face>,
    /// What to send to someone who may ask. Empty for none.
    pub link: String,
    /// Whose link the user has opened.
    pub invited: Option<Face>,
    /// Why the last thing that the user wanted did not work.
    pub problem: Option<String>,
    /// Whether contacts see when the user is online.
    pub shares_status: bool,
    /// Whether members of the server in view can find the user by name.
    pub discoverable: bool,
    /// Whom the user found that way.
    pub found: Option<Vec<Face>>,
}

/// What someone is to the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, uniffi::Enum)]
pub enum Relation {
    /// The user themselves, or someone who cannot be a contact.
    #[default]
    Unknown,
    Stranger,
    Contact,
    /// Waits for the user's answer.
    Asking,
    Asked,
    Blocked,
}

impl Relation {
    pub fn of(state: &State, user: &[u8; 32]) -> Self {
        if state.blocked.contains_key(user) {
            return Self::Blocked;
        }
        if !state.contacts.known || !state.is_other(user) {
            return Self::Unknown;
        }
        match state.contacts.relation(user) {
            beamspeak_core::Relation::Stranger => Self::Stranger,
            beamspeak_core::Relation::Contact => Self::Contact,
            beamspeak_core::Relation::Asking => Self::Asking,
            beamspeak_core::Relation::Asked => Self::Asked,
            beamspeak_core::Relation::Blocked => Self::Blocked,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default, uniffi::Record)]
pub struct Site {
    pub name: String,
    pub url: String,
    pub shown: bool,
    pub unread: bool,
    pub rooms: Vec<Room>,
}

#[derive(Debug, Clone, PartialEq, Default, uniffi::Record)]
pub struct Room {
    pub name: String,
    pub shown: bool,
    /// Whether someone mentioned the user there.
    pub mentioned: bool,
    /// Whether the user is in voice there.
    pub talking: bool,
    /// Whether only those who were let in may enter.
    pub private: bool,
    /// Whether the user may let others in.
    pub can_invite: bool,
    /// Whether the user was let in themselves, for [`crate::Phone::give_up`].
    pub granted: bool,
}

#[derive(Debug, Clone, PartialEq, Default, uniffi::Record)]
pub struct Conversation {
    pub scope: String,
    pub name: String,
    pub shown: bool,
    pub unread: bool,
    /// Whether others are in a call there.
    pub calling: bool,
}

/// Where the user writes to. Messages name it, so that nothing gets to another
/// place because the view just changed.
#[derive(Debug, Clone, PartialEq, Eq, Default, uniffi::Record)]
pub struct Place {
    pub server: String,
    pub channel: String,
    pub is_private: bool,
    pub privacy: String,
    pub can_call: bool,
    pub title: String,
    /// Why the user cannot write here, if they cannot.
    pub closed: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default, uniffi::Record)]
pub struct Group {
    pub title: String,
    pub people: Vec<Face>,
}

#[derive(Debug, Clone, PartialEq, Default, uniffi::Record)]
pub struct Face {
    pub name: String,
    pub handle: String,
    pub is_me: bool,
    /// For [`crate::Phone::block`]. Empty for those who cannot be blocked.
    pub user: String,
    pub relation: Relation,
    pub blocked: bool,
    /// Whether they are online somewhere, if they share that with the user.
    pub online: bool,
    /// From 0 to 1.
    pub hue: f32,
    /// Their icon, row by row, as many of each.
    pub dots: Vec<bool>,
    pub in_voice: bool,
    pub muted: bool,
    pub speaking: bool,
}

#[derive(Debug, Clone, PartialEq, Default, uniffi::Record)]
pub struct Voice {
    /// Whether the user is in voice, no matter where.
    pub on: bool,
    /// Whether that is in the place in view.
    pub here: bool,
    /// What to call where it is.
    pub title: String,
    /// Where it is, if that is a private conversation.
    pub call: Option<String>,
    pub muted: bool,
    pub speaking: bool,
    pub connecting: bool,
    pub captions: bool,
    /// One line about voice here, or about the user's own.
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Default, uniffi::Record)]
pub struct Caption {
    pub name: String,
    pub hue: f32,
    pub text: String,
}

/// The icon of someone who goes by this name.
#[uniffi::export]
pub fn face_of(name: String) -> Face {
    face(&name)
}

fn face(name: &str) -> Face {
    Face {
        name: name.into(),
        hue: name_hue(name),
        dots: name_dots(name).into_iter().flatten().collect(),
        ..Default::default()
    }
}

impl Place {
    pub fn of(state: &State, is_private: bool) -> Self {
        Self {
            server: state.server.clone(),
            channel: state.channel.clone(),
            is_private,
            privacy: state.privacy().into(),
            can_call: state.can_call(),
            title: state.title(),
            closed: state.closed.clone(),
        }
    }
}

impl Screen {
    /// Draws what one server and the place in view there have to say.
    pub fn show(&mut self, state: &State, phone: Option<&State>, voice: &State) {
        let view = phone.unwrap_or(state);
        self.connected = true;
        self.alias.clone_from(&state.alias);
        self.online = view.is_online();
        self.waiting = view.is_waiting();
        self.status = view.status.label().into();
        // The page about the invite says it.
        self.trouble = view.status.trouble().filter(|_| state.preview.is_none());
        self.tip.clone_from(&state.tip);
        self.preview = state.preview.as_ref().map(|it| Invitation {
            title: it.title(),
            text: it.explain(),
        });
        self.is_guest = state.is_guest;
        self.is_owner = state.is_owner;
        self.needs_sign_in = matches!(state.status, Status::SignIn(_));
        self.needs_invite = state.needs_invite;
        self.has_directs = state.has_directs;
        self.place = Place::of(view, phone.is_some());
        self.can_attach = view.file_limit > 0 && view.closed.is_none();
        let sending = view.sending.iter().map(|it| Sending {
            id: it.id,
            name: it.name.clone(),
            percent: it.percent,
        });
        self.sending = sending.collect();
        let directs = state.listed_directs().into_iter();
        let directs = directs.map(|(scope, direct)| Conversation {
            scope: scope.clone(),
            name: direct.name(),
            shown: phone.is_some_and(|it| it.channel == *scope),
            unread: direct.is_unread(),
            calling: !direct.talking.is_empty(),
        });
        self.conversations = directs.collect();
        let me = |member: &Member| member.user == [0; 32] && member.handle.is_empty();
        let groups = view.groups().into_iter().map(|(title, members)| Group {
            title: title.into(),
            people: members.iter().map(|it| person(it, me(it), view)).collect(),
        });
        self.groups = groups.collect();
        self.voice_count = view.voice_count();
        self.has_earlier = view.earlier != Earlier::Nothing;
        self.loading_earlier = view.earlier == Earlier::Loading;
        self.keep = view.keep.map(|it| it.limit.label()).unwrap_or_default();
        let on = voice.in_voice;
        let here = (&voice.server, &voice.channel) == (&view.server, &view.channel);
        self.voice = Voice {
            on,
            here: on && here,
            title: voice.title(),
            call: (on && beamspeak_core::is_direct(&voice.channel)).then(|| voice.channel.clone()),
            muted: voice.muted,
            speaking: voice.speaking,
            connecting: voice.is_voice_waiting(),
            captions: voice.captioning,
            summary: if on { voice } else { view }.voice_summary(),
        };
        self.can_share = on && voice.can_share;
        self.shares = shares(voice);
        let captions = if on { voice } else { view }.captions().into_iter();
        let captions = captions.map(|(name, remark)| Caption {
            name: name.into(),
            hue: name_hue(name),
            text: remark.text.clone(),
        });
        self.captions = captions.collect();
        self.delete_account_link =
            has_account(state).then(|| format!("{}/#delete", state.accounts));
        self.home_title = match has_account(state) {
            true => "Contacts".into(),
            false => "Home".into(),
        };
        self.can_silence = state.has_directs && !view.channel.is_empty();
        self.silenced = state.silenced.contains(&view.channel);
        let ringing = state.ringing.iter().map(|it| Ringing {
            id: it.id.clone(),
            server: it.server.clone(),
            scope: it.scope.clone(),
            name: it.from.clone(),
            title: it.title(),
            quiet: it.quiet,
        });
        self.ringing = ringing.collect();
        self.can_invite = state.can_invite;
        self.invite = state.invite.as_ref().map(|it| Invite {
            link: it.link.clone(),
            note: it.instructions(),
            channel: it.channel.clone(),
        });
    }

    /// Draws the first page instead of the channel.
    pub fn show_home(&mut self, state: &State) {
        self.at_home = true;
        self.place = Place {
            server: state.server.clone(),
            title: self.home_title.clone(),
            ..Default::default()
        };
        self.voice.here = false;
        self.can_silence = false;
        self.groups.clear();
        self.sending.clear();
        self.can_attach = false;
        self.has_earlier = false;
        if !self.voice.on {
            self.captions.clear();
        }
    }
}

fn has_account(state: &State) -> bool {
    !state.accounts.is_empty() && !state.handle.is_empty()
}

impl Book {
    pub fn of(state: &State) -> Self {
        let contacts = &state.contacts;
        let some = |people: &[Contact]| people.iter().map(|it| friend(it, state)).collect();
        let mut blocked: Vec<Face> = some(&contacts.blocked);
        for (user, handle) in &state.blocked {
            if !contacts.blocked.iter().any(|it| it.account == *user) {
                let contact = Contact {
                    account: *user,
                    handle: match handle.is_empty() {
                        true => hex(&user[..4]),
                        false => handle.clone(),
                    },
                    online: false,
                };
                blocked.push(friend(&contact, state));
            }
        }
        blocked.iter_mut().for_each(|it| it.blocked = true);
        Self {
            available: has_account(state),
            known: contacts.known,
            people: some(&contacts.people),
            asking: some(&contacts.asking),
            asked: some(&contacts.asked),
            blocked,
            link: contacts.link.clone(),
            invited: contacts.invited.as_ref().map(|(it, _)| friend(it, state)),
            problem: contacts.problem.clone(),
            shares_status: contacts.shares_status,
            discoverable: state.discoverable,
            found: state.found.as_deref().map(some),
        }
    }
}

fn friend(contact: &Contact, state: &State) -> Face {
    Face {
        handle: contact.handle.clone(),
        user: hex(&contact.account),
        relation: Relation::of(state, &contact.account),
        online: contact.online,
        ..face(&contact.handle)
    }
}

fn person(member: &Member, is_me: bool, state: &State) -> Face {
    let name = if is_me { &state.name } else { &member.name };
    Face {
        // With a remark for the user.
        name: member.name.clone(),
        handle: if is_me { &state.handle } else { &member.handle }.clone(),
        is_me,
        user: known(state, &member.user),
        relation: Relation::of(state, &member.user),
        blocked: member.blocked,
        in_voice: member.in_voice,
        muted: member.muted,
        speaking: member.speaking,
        ..face(name)
    }
}
