//! Server membership and channel access. The empty channel means the server.

use std::time::{SystemTime, UNIX_EPOCH};

use beamspeak_core::{Allowed, Client, Inviting, Person, State, file_size, hex};
use beamspeak_tower::Layout;

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Members {
    pub server: String,
    pub channel: String,
    pub loading: bool,
    pub can_invite: bool,
    pub granted: bool,
    pub private: bool,
    pub people: Vec<AccessPerson>,
    pub invites: Vec<ActiveInvite>,
    /// Empty until the owner has the current policy.
    pub inviting: String,
    pub policies: Vec<String>,
    /// Eligible people, when the policy is Selected members.
    pub inviters: Vec<AccessPerson>,
    pub permissions: Option<Permissions>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct AccessPerson {
    pub user: String,
    pub name: String,
    pub handle: String,
    pub note: String,
    pub is_me: bool,
    pub removable: bool,
    pub selected: bool,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ActiveInvite {
    pub code: String,
    pub link: String,
    pub note: String,
    pub ending: bool,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Permissions {
    pub files: String,
    pub sharing: String,
    pub choices: Vec<String>,
    pub space: u64,
    pub spaces: Vec<SpaceChoice>,
    pub used: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SpaceChoice {
    pub bytes: u64,
    pub label: String,
}

#[derive(Debug, Clone, uniffi::Enum)]
pub enum MemberAct {
    Invite { people: u32, history: bool },
    Cancel { code: String },
    Remove { user: String },
    GiveUp,
    DeleteChannel,
    Entry { private: bool },
    Inviting { policy: String },
    Select { user: String, selected: bool },
    Files { choice: String },
    Sharing { choice: String },
    Space { bytes: u64 },
}

impl MemberAct {
    /// Complete policies are published as one message. Do not compute the next
    /// edit from the old policy while a previous change is in flight.
    pub fn settled(&self, panel: &Members) -> bool {
        let rules = panel.permissions.as_ref();
        match self {
            Self::Entry { private } => panel.inviting.is_empty() || panel.private == *private,
            Self::Inviting { policy } => {
                panel.inviting == *policy || !panel.policies.contains(policy)
            }
            Self::Select { user, selected } => !panel
                .inviters
                .iter()
                .any(|it| it.user == *user && it.selected != *selected),
            Self::Files { choice } => {
                rules.is_none_or(|it| it.files == *choice || !it.choices.contains(choice))
            }
            Self::Sharing { choice } => {
                rules.is_none_or(|it| it.sharing == *choice || !it.choices.contains(choice))
            }
            Self::Space { bytes } => rules.is_none_or(|it| {
                it.space == *bytes || !it.spaces.iter().any(|space| space.bytes == *bytes)
            }),
            _ => true,
        }
    }

    pub fn edits_policy(&self) -> bool {
        matches!(
            self,
            Self::Entry { .. }
                | Self::Inviting { .. }
                | Self::Select { .. }
                | Self::Files { .. }
                | Self::Sharing { .. }
                | Self::Space { .. }
        )
    }
}

#[derive(Debug, Clone, uniffi::Enum)]
pub enum ServerAct {
    Add { name: String, url: String },
    Rename { url: String, name: String },
    Remove { url: String },
    Shift { url: String, later: bool },
    Swap { from: u32, to: u32 },
    MoveRoom { slot: u32, from: u32, to: u32 },
}

impl ServerAct {
    pub fn apply(self, layout: &mut Layout, home: &str) -> anyhow::Result<()> {
        match self {
            Self::Swap { from, to } => {
                let slot = |index: u32| {
                    layout
                        .slots()
                        .nth(index as usize)
                        .ok_or_else(|| anyhow::anyhow!("Unknown tower position"))
                };
                let (a, b) = (slot(from)?, slot(to)?);
                layout.swap(a, b);
                Ok(())
            }
            Self::MoveRoom { slot, from, to } => {
                let slot = layout
                    .slots()
                    .nth(slot as usize)
                    .ok_or_else(|| anyhow::anyhow!("Unknown tower position"))?;
                anyhow::ensure!(
                    layout
                        .site(slot)
                        .is_some_and(|site| (from.max(to) as usize) < site.rooms.len()),
                    "Unknown room"
                );
                layout.move_room(slot, from as usize, to as usize);
                Ok(())
            }
            Self::Add { name, url } => layout.add(&name, &url),
            Self::Rename { url, name } => layout.rename(&url, &name),
            Self::Remove { url } => {
                anyhow::ensure!(url != home, "The home server stays in the list");
                layout.remove(&url)
            }
            Self::Shift { url, later } => {
                layout.shift(&url, home, later);
                Ok(())
            }
        }
    }
}

fn policy<'a>(state: &'a State, channel: &str) -> Option<&'a Inviting> {
    if channel.is_empty() {
        return Some(&state.roster.as_ref()?.inviting);
    }
    let access = state.access.as_ref()?;
    (access.name == channel).then_some(&access.inviting)
}

impl Members {
    pub fn of(state: &State, server: &str, channel: &str) -> Option<Self> {
        if server != state.server || !state.is_online() {
            return None;
        }
        let whole = channel.is_empty();
        let listed = state.channels.iter().find(|it| it.name == channel);
        let (can_manage, can_invite, granted, private) = if whole {
            (state.can_manage, state.can_invite, false, false)
        } else {
            let room = listed.filter(|it| !it.remembered)?;
            (
                state.is_owner,
                state.is_owner || room.can_invite,
                room.granted,
                room.private,
            )
        };
        if !can_manage && !can_invite && !granted {
            return None;
        }
        let members = state.roster.as_ref().map_or(&[][..], |it| &it.people);
        let access = state.access.as_ref().filter(|it| it.name == channel);
        let private = access.map_or(private, |it| it.private);
        let let_in = access.map_or(&[][..], |it| &it.people);
        let current = policy(state, channel).filter(|_| can_manage);
        let person = |it: &Person| AccessPerson {
            user: hex(&it.user),
            name: it.name.clone(),
            handle: it.handle.clone(),
            note: it.note().into(),
            is_me: it.is_me,
            removable: !it.is_owner && (whole || private || it.is_guest),
            selected: matches!(current, Some(Inviting::Selected(users)) if users.contains(&it.user)),
        };
        let mut inviters = Vec::new();
        if matches!(current, Some(Inviting::Selected(_))) {
            let ordinary = members.iter().filter(|it| !private && !it.is_guest);
            let mut seen = std::collections::BTreeSet::new();
            for it in ordinary.chain(let_in).filter(|it| !it.is_owner) {
                if seen.insert(it.user) {
                    inviters.push(person(it));
                }
            }
        }
        let people = if whole { members } else { let_in };
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let invites = state
            .open_invites(channel)
            .iter()
            .map(|it| ActiveInvite {
                code: it.code.clone(),
                link: it.link.clone(),
                note: it.note(now),
                ending: it.ends_soon(now),
            })
            .collect();
        let permissions = state
            .rules
            .filter(|_| whole && can_manage)
            .map(|it| Permissions {
                files: it.files.label().into(),
                sharing: it.sharing.label().into(),
                choices: Allowed::CHOICES
                    .iter()
                    .map(|it| it.label().into())
                    .collect(),
                space: it.file_space,
                spaces: it
                    .spaces()
                    .into_iter()
                    .map(|(bytes, label)| SpaceChoice { bytes, label })
                    .collect(),
                used: file_size(it.file_space_used),
            });
        Some(Self {
            server: server.into(),
            channel: channel.into(),
            loading: can_manage && current.is_none(),
            can_invite,
            granted,
            private,
            people: people.iter().filter(|_| can_manage).map(person).collect(),
            invites,
            inviting: current.map_or("", Inviting::label).into(),
            policies: current
                .into_iter()
                .flat_map(Inviting::choices)
                .map(|it| it.label().into())
                .collect(),
            inviters,
            permissions,
        })
    }

    pub fn apply(self, client: &mut Client, act: MemberAct) {
        let state = client.state();
        let channel = self.channel.as_str();
        let Some(now) = Self::of(state, &self.server, channel) else {
            return;
        };
        let whole = channel.is_empty();
        match act {
            MemberAct::Invite { people, history } => {
                if now.can_invite
                    && (1..=beamspeak_core::MAX_INVITED).contains(&people)
                    && (!history || (!whole && state.is_owner))
                {
                    client.create_invite(people, channel, history);
                }
            }
            MemberAct::Cancel { code } => {
                if now.invites.iter().any(|it| it.code == code) {
                    client.cancel_invite(&code);
                }
            }
            MemberAct::GiveUp if now.granted => client.revoke(channel, None),
            MemberAct::DeleteChannel if !whole && state.is_owner && !now.loading => {
                client.remove_channel(channel);
            }
            MemberAct::Remove { user } => {
                if let Some(id) = super::app::parse_user(&user)
                    && now.people.iter().any(|it| it.user == user && it.removable)
                {
                    if whole {
                        client.remove_member(id);
                    } else {
                        client.revoke(channel, Some(id));
                    }
                }
            }
            MemberAct::Files { .. } | MemberAct::Sharing { .. } | MemberAct::Space { .. } => {
                let Some(mut rules) = state.rules.filter(|_| now.permissions.is_some()) else {
                    return;
                };
                let allowed =
                    |label: String| Allowed::CHOICES.into_iter().find(|it| it.label() == label);
                match act {
                    MemberAct::Files { choice } => {
                        rules.files = allowed(choice).unwrap_or(rules.files)
                    }
                    MemberAct::Sharing { choice } => {
                        rules.sharing = allowed(choice).unwrap_or(rules.sharing)
                    }
                    MemberAct::Space { bytes } if rules.spaces().iter().any(|it| it.0 == bytes) => {
                        rules.file_space = bytes
                    }
                    _ => return,
                }
                if Some(rules) != state.rules {
                    client.set_rules(rules);
                }
            }
            _ => {
                if now.inviting.is_empty()
                    || now.private != self.private
                    || now.inviting != self.inviting
                {
                    return;
                }
                let Some(mut inviting) = policy(state, channel).cloned() else {
                    return;
                };
                let mut private = now.private;
                match act {
                    MemberAct::Entry { private: value } if !whole => private = value,
                    MemberAct::Inviting { policy } => {
                        let Some(choice) = inviting
                            .choices()
                            .into_iter()
                            .find(|it| it.label() == policy)
                        else {
                            return;
                        };
                        inviting = choice;
                    }
                    MemberAct::Select { user, selected } => {
                        if let Some(id) = super::app::parse_user(&user)
                            && now
                                .inviters
                                .iter()
                                .any(|it| it.user == user && it.selected != selected)
                        {
                            inviting.toggle(id);
                        } else {
                            return;
                        }
                    }
                    _ => return,
                }
                if whole {
                    client.set_inviting(&inviting);
                } else {
                    client.set_channel(channel, private, &inviting);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use beamspeak_core::{Channel, ChannelAccess, Identity, Roster, Session, Status};

    use super::*;

    #[test]
    fn only_eligible_people_can_invite_or_be_removed() {
        let session = Session::new(Identity::from_seed([1; 32]), None);
        let mut state = session.state().clone();
        state.status = Status::Online;
        state.server = "home".into();
        state.can_manage = true;
        state.is_owner = true;
        state.channels = vec![Channel {
            name: "den".into(),
            ..Default::default()
        }];
        let owner = Person {
            is_owner: true,
            user: [1; 32],
            ..Default::default()
        };
        let member = Person {
            user: [2; 32],
            ..Default::default()
        };
        let guest = Person {
            is_guest: true,
            user: [3; 32],
            ..Default::default()
        };
        let selected = Inviting::Selected([guest.user].into());
        state.roster = Some(Roster {
            people: vec![owner.clone(), member.clone(), guest.clone()],
            inviting: selected.clone(),
            ..Default::default()
        });
        state.access = Some(ChannelAccess {
            name: "den".into(),
            people: vec![owner, guest],
            inviting: selected,
            ..Default::default()
        });
        let server = Members::of(&state, "home", "").unwrap();
        assert_eq!(server.inviters.len(), 1);
        assert_eq!(server.inviters[0].user, hex(&member.user));
        let open = Members::of(&state, "home", "den").unwrap();
        assert_eq!(open.inviters.len(), 2);
        assert!(open.inviters[1].selected);
        assert!(!open.people[0].removable && open.people[1].removable);
        state.access.as_mut().unwrap().private = true;
        let private = Members::of(&state, "home", "den").unwrap();
        assert_eq!(private.inviters.len(), 1);
        assert!(private.inviters[0].selected);
        assert!(Members::of(&state, "elsewhere", "den").is_none());
        state.channels[0].remembered = true;
        assert!(Members::of(&state, "home", "den").is_none());
    }
}
