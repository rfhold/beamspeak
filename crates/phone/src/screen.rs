//! Everything that an app draws, apart from the messages.

use beamspeak_core::{Earlier, Member, State, Status, hex, name_dots, name_hue};

use crate::log::known;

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
    /// Whether to offer [`crate::Phone::use_invite`].
    pub needs_invite: bool,
    /// The servers to choose from, the home first.
    pub sites: Vec<Site>,
    pub has_directs: bool,
    /// Private ones.
    pub conversations: Vec<Conversation>,
    /// Where the messages in view are.
    pub place: Place,
    /// Everyone there.
    pub groups: Vec<Group>,
    pub head_count: String,
    /// Whether there are older messages to load, and whether they are coming.
    pub has_earlier: bool,
    pub loading_earlier: bool,
    /// How long messages stay there. Empty if that is not known.
    pub keep: String,
    pub voice: Voice,
    /// What was just said aloud, the latest last.
    pub captions: Vec<Caption>,
    /// Whom the user has blocked, here or on other servers.
    pub blocked: Vec<Face>,
    /// The page that deletes the user's account, if they have one.
    pub delete_account_link: Option<String>,
    pub can_invite: bool,
    /// A new link to send to others, and what to say about it.
    pub invite: Option<String>,
    pub invite_note: String,
    /// Changes whenever [`crate::Phone::log`] does.
    pub log_version: u64,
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
    pub blocked: bool,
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
        self.trouble = view.status.trouble();
        self.needs_sign_in = matches!(state.status, Status::SignIn(_));
        self.needs_invite = state.needs_invite;
        self.has_directs = state.has_directs;
        self.place = Place::of(view, phone.is_some());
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
        self.head_count = view.head_count();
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
        let captions = if on { voice } else { view }.captions().into_iter();
        let captions = captions.map(|(name, remark)| Caption {
            name: name.into(),
            hue: name_hue(name),
            text: remark.text.clone(),
        });
        self.captions = captions.collect();
        let blocked = state.blocked.iter().map(|(user, handle)| {
            let user = hex(user);
            let face = face(if handle.is_empty() {
                &user[..8]
            } else {
                handle
            });
            Face {
                handle: handle.clone(),
                user,
                blocked: true,
                ..face
            }
        });
        self.blocked = blocked.collect();
        let signed_in = !state.accounts.is_empty() && !state.handle.is_empty();
        self.delete_account_link = signed_in.then(|| format!("{}/#delete", state.accounts));
        self.can_invite = state.can_invite;
        self.invite = state.invite.as_ref().map(|it| it.link.clone());
        let note = state.invite.as_ref().map(|it| it.instructions());
        self.invite_note = note.unwrap_or_default();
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
        blocked: member.blocked,
        in_voice: member.in_voice,
        muted: member.muted,
        speaking: member.speaking,
        ..face(name)
    }
}
