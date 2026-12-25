use std::collections::BTreeMap;
use std::fmt;

use beamspeak_voice::proximity::Pose;

/// More would leave no room for the chat.
const MAX_CAPTIONS: usize = 3;

/// Everything a user interface shows, apart from the chat history.
#[derive(Debug, Clone, PartialEq)]
pub struct State {
    pub status: Status,
    /// This connection's participant id. Empty until online.
    pub id: String,
    /// What to show: the alias, made unique in this channel, or else a part of
    /// the key.
    pub name: String,
    /// What the user wants to be called. May be empty.
    pub alias: String,
    /// Whether the user may invite others to this server.
    pub can_invite: bool,
    /// A link that lets one person in, once asked for.
    pub invite: Option<String>,
    pub channel: String,
    pub in_voice: bool,
    pub muted: bool,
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
    /// Everyone else in the channel, by participant id.
    pub members: BTreeMap<String, Member>,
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
    /// Their account, or else their public key. Stays the same everywhere.
    pub user: [u8; 32],
    pub pose: Option<Pose>,
    pub in_voice: bool,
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

impl State {
    pub fn is_online(&self) -> bool {
        self.status == Status::Online
    }

    /// The user, as others see them.
    pub fn me(&self) -> Member {
        Member {
            name: self.name.clone(),
            in_voice: self.in_voice,
            speaking: self.speaking,
            remark: self.remark.clone(),
            link: self.relay,
            ..Default::default()
        }
    }

    /// Everyone in the channel, under headings, those in voice first.
    pub fn groups(&self) -> Vec<(&'static str, Vec<Member>)> {
        let mut me = self.me();
        me.name.push_str(" (you)");
        let everyone = std::iter::once(me).chain(self.members.values().cloned());
        let (talking, here) = everyone.partition(|member| member.in_voice);
        let mut groups = vec![("In voice", talking), ("Text only", here)];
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
                Some(LinkPhase::Connected) | None => match &self.caption_problem {
                    Some(problem) => format!("no captions: {problem}"),
                    None => self.audio.clone(),
                },
            };
        }
        match self.members.values().filter(|m| m.in_voice).count() {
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

    /// How many are in this channel.
    pub fn head_count(&self) -> String {
        match self.members.len() + 1 {
            1 => "Only you".into(),
            n => format!("{n} people"),
        }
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

/// The hue, from 0 to 1, that goes with a name made of a key's digits.
pub fn name_hue(name: &str) -> f32 {
    let digits = name.get(..4).unwrap_or_default();
    let hue = u16::from_str_radix(digits, 16).unwrap_or_default();
    f32::from(hue) / f32::from(u16::MAX)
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
        let me = vec![format!("{} (you)", state.name)];
        assert_eq!(summary(&state), [("Text only", me.clone())]);

        let talking = Member {
            name: "ann".into(),
            in_voice: true,
            ..Default::default()
        };
        state.members.insert("z".into(), talking);
        let ann = vec!["ann".into()];
        assert_eq!(summary(&state), [("In voice", ann), ("Text only", me)]);
    }
}
