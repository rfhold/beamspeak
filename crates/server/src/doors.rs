//! Lets people in, and shows out whoever lost access.

use std::time::SystemTime;

use beamspeak_protocol as pb;
use beamspeak_protocol::{Body, CHANNEL_CODE};
use beamspeak_tower::{CHANNEL, LAYOUT, Layout};

use crate::Shared;
use crate::access::{Invite, Standing, User};
use crate::connection::{Refusal, refuse};
use crate::hub::{Hub, Outbox};
use crate::manage::describe;
use crate::people::is_private;
use crate::talk::or_unsaved;

/// The channel of a server that names no other.
const LOBBY: &str = "lobby";

impl Shared {
    pub fn standing(&self, user: &User) -> Standing {
        match &self.config.members {
            _ if self.config.is_owner(user) => Standing::Owner,
            Some(members) if !members.contains(user) => Standing::Outsider,
            _ => Standing::Member,
        }
    }

    /// Whether they may be here at all, if only in some channel.
    pub fn is_welcome(&self, user: &User) -> bool {
        self.standing(user) != Standing::Outsider || !self.access.grants(user).is_empty()
    }

    /// The first message that they may read in a channel. `None` if they may not
    /// enter.
    pub fn since(&self, user: &User, channel: &str) -> Option<u64> {
        self.access.since(user, self.standing(user), channel)
    }

    /// Uses up the invite of someone who needs one. Returns why it did not work
    /// if they may be here without it.
    pub async fn let_in(
        &self,
        user: &User,
        invite: &str,
        accepts: bool,
        outbox: &Outbox,
    ) -> Result<Option<Refusal>, Refusal> {
        if self.standing(user) != Standing::Outsider {
            return Ok(None);
        }
        let is_for_channel = invite.starts_with(CHANNEL_CODE);
        if self.is_welcome(user) && (invite.is_empty() || is_for_channel) {
            return Ok(None);
        }
        if is_for_channel {
            if accepts {
                self.accept_invite(user, invite).await?;
                return Ok(None);
            }
            let preview = self.preview(user, invite)?;
            outbox.send(0, Body::InvitePreview(preview));
            return refuse("confirm_invite", "accept the invite to that channel first");
        }
        match self.join(user, invite).await {
            Err(problem) if self.is_welcome(user) => Ok(Some(problem)),
            joined => joined.map(|()| None),
        }
    }

    /// Makes them a member of the whole server.
    async fn join(&self, user: &User, invite: &str) -> Result<(), Refusal> {
        let Some(members) = self.config.members.as_ref().filter(|_| !invite.is_empty()) else {
            return refuse("invite_required", "you need an invite to this server");
        };
        if let Some(maker) = self.access.maker(invite)
            && !self.access.may_invite(&maker, self.standing(&maker))
        {
            let message = "whoever made this invite can no longer invite others";
            return refuse("invalid_invite", message);
        }
        match members.redeem(invite, user, SystemTime::now()).await {
            Ok(()) => {
                self.tell_channels();
                Ok(())
            }
            Err(err) => refuse("invalid_invite", err.to_string()),
        }
    }

    fn look(&self, user: &User, code: &str) -> Result<(String, Invite), Refusal> {
        let standing = |user: &User| self.standing(user);
        let found = self.access.look(code, user, standing, SystemTime::now());
        found.or_else(|err| refuse("invalid_invite", err.to_string()))
    }

    pub fn preview(&self, user: &User, code: &str) -> Result<pb::InvitePreview, Refusal> {
        let (channel, invite) = self.look(user, code)?;
        let invite = crate::access::describe_invite(&channel, code.into(), &invite);
        Ok(pb::InvitePreview {
            code: invite.code,
            // It takes nothing away.
            history: invite.history || self.since(user, &channel) == Some(0),
            channel,
            expires_ms: invite.expires_ms,
            guest: !self.is_welcome(user),
        })
    }

    /// Lets them into the channel that the invite is for.
    pub async fn accept_invite(&self, user: &User, code: &str) -> Result<(), Refusal> {
        let (channel, _) = self.look(user, code)?;
        let Some(histories) = &self.histories else {
            return refuse("no_store", "this server cannot remember invites");
        };
        let mut history = or_unsaved(histories.open(&channel, crate::connection::now_ms()).await)?;
        let standing = |user: &User| self.standing(user);
        let next = history.next();
        let now = SystemTime::now();
        let accepted = self.access.redeem(code, user, standing, next, now).await;
        drop(history);
        match accepted {
            Ok(_) => {
                self.tell_channels();
                Ok(())
            }
            Err(err) => refuse("invalid_invite", err.to_string()),
        }
    }

    /// The channels that this server is known by: its part of the tower, if it has
    /// one.
    pub fn rooms(&self, hub: &Hub) -> Vec<String> {
        let layout = hub.object(CHANNEL, LAYOUT);
        let layout = layout.and_then(|it| Layout::parse(&it.value).ok());
        let rooms = layout.map(|it| self.own_rooms(&it)).unwrap_or_default();
        match rooms.is_empty() {
            true => vec![LOBBY.into()],
            false => rooms,
        }
    }

    pub fn own_rooms(&self, layout: &Layout) -> Vec<String> {
        let sites = layout.sites().map(|(_, site)| site);
        let own = sites.filter(|it| self.config.is_here(&it.url));
        own.flat_map(|it| it.channels().cloned()).collect()
    }

    /// Those that this user may enter.
    pub fn channel_list(&self, hub: &Hub, user: &User) -> pb::ChannelList {
        let standing = self.standing(user);
        let mut names = self.rooms(hub);
        for name in self.access.channels() {
            if !names.contains(&name) {
                names.push(name);
            }
        }
        let listed = names.len();
        for name in self.recent.list(user) {
            if !names.contains(&name) {
                names.push(name);
            }
        }
        let granted = self.access.grants(user);
        let channels = names.into_iter().enumerate().filter_map(|(index, name)| {
            self.access.since(user, standing, &name)?;
            let private = self.access.is_private(&name);
            let needs_grant = match standing {
                Standing::Owner => false,
                Standing::Member => private,
                Standing::Outsider => true,
            };
            Some(pb::Channel {
                private,
                remembered: index >= listed,
                can_invite: self.access.may_invite_to(user, standing, &name),
                granted: needs_grant && granted.contains(&name),
                name,
            })
        });
        let invites = match standing {
            Standing::Owner => Vec::new(),
            _ => self.invites_by(user),
        };
        pb::ChannelList {
            channels: channels.collect(),
            evicted_shortcut: String::new(),
            can_create: standing == Standing::Owner && self.config.store.is_some(),
            can_invite: self.config.members.is_some() && self.access.may_invite(user, standing),
            is_guest: standing == Standing::Outsider,
            invites,
        }
    }

    /// The open invites that someone made, for them to cancel.
    fn invites_by(&self, user: &User) -> Vec<pb::Invite> {
        let now = SystemTime::now();
        let mut invites = self.access.invites_by(user, now);
        let made = self.access.made(user);
        if let Some(members) = self.config.members.as_ref().filter(|_| !made.is_empty()) {
            let open = members.invites(now).into_iter();
            invites.extend(open.filter(|it| made.contains(&it.code)).map(describe));
        }
        invites
    }

    pub fn tell_channels(&self) {
        let mut hub = self.hub.lock().unwrap();
        hub.tell_each(|user| Body::ChannelList(self.channel_list(&hub, user)));
        // Guests may have become members, or the other way around.
        self.tell_allowances(&mut hub);
    }

    /// Has everyone out who may no longer be where they are, and tells the others
    /// what they may enter now.
    pub fn enforce(&self) {
        let mut hub = self.hub.lock().unwrap();
        let mut gone = Vec::new();
        for scope in hub.scopes() {
            if !is_private(&scope) {
                gone.extend(hub.evict(&scope, |it| self.since(&it.user, &scope).is_some()));
            }
        }
        drop(hub);
        self.silence(gone);
        self.tell_channels();
    }

    /// Ends the voice of these.
    pub fn silence(&self, gone: Vec<u32>) {
        for voice_id in gone {
            self.hang_up(voice_id);
        }
    }
}
