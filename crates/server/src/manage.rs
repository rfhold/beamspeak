//! What owners decide, and those whom they let invite others.

use std::time::{SystemTime, UNIX_EPOCH};

use beamspeak_protocol as pb;
use beamspeak_protocol::{Body, CHANNEL_CODE};
use beamspeak_tower::{CHANNEL, LAYOUT};

use crate::Members;
use crate::access::{Policy, Standing, User, describe_invite};
use crate::connection::{Refusal, check_name, parse_user, refuse};
use crate::members::{Open, new_code};
use crate::people::is_private;
use crate::talk::{Talker, or_unsaved};

fn or_refused<T>(result: anyhow::Result<T>, code: &'static str) -> Result<T, Refusal> {
    result.or_else(|err| refuse(code, err.to_string()))
}

impl Talker {
    fn check_owner(&self) -> Result<(), Refusal> {
        match self.is_owner() {
            true => Ok(()),
            false => refuse("not_allowed", "only the server's owners may do that"),
        }
    }

    fn members(&self) -> Result<&Members, Refusal> {
        match &self.shared.config.members {
            Some(members) => Ok(members),
            None => refuse("not_allowed", "anyone may join this server"),
        }
    }

    fn standing(&self) -> Standing {
        self.shared.standing(&self.member.user)
    }

    fn answer(&self, body: Body) {
        self.member.outbox.send(0, body);
    }

    pub async fn invite(&self, request: pb::InviteCreate) -> Result<(), Refusal> {
        let pb::InviteCreate {
            people,
            channel,
            history,
        } = request;
        let (people, now) = (people.max(1), SystemTime::now());
        let (user, access) = (&self.member.user, &self.shared.access);
        if !channel.is_empty() {
            self.check_channel(&channel)?;
            let made = access.invite(&channel, user, self.standing(), (people, history), now);
            let (code, invite) = or_refused(made.await, "no_invite")?;
            self.answer(Body::Invite(describe_invite(&channel, code, &invite)));
            self.shared.tell_channels();
            return Ok(());
        }
        let members = self.members()?;
        let code = or_refused(new_code(), "no_invite")?;
        if !self.is_owner() {
            let open = members.invites(now).into_iter().map(|it| it.code).collect();
            let noted = access.note_maker(&code, user, self.standing(), &open, now);
            or_refused(noted.await, "not_allowed")?;
        }
        let invite = or_refused(members.invite(code, people, now).await, "no_invite")?;
        self.answer(Body::Invite(describe(invite)));
        self.shared.tell_channels();
        Ok(())
    }

    pub async fn cancel_invite(&self, code: &str) -> Result<(), Refusal> {
        let (user, access) = (&self.member.user, &self.shared.access);
        if code.starts_with(CHANNEL_CODE) {
            let cancelled = access.cancel(code, user, self.standing()).await;
            or_refused(cancelled, "not_cancelled")?;
            self.shared.tell_channels();
            return Ok(());
        }
        if !self.is_owner() && access.maker(code).as_ref() != Some(user) {
            return refuse("not_allowed", "that is not your invite");
        }
        let cancelled = self.members()?.cancel(code, SystemTime::now()).await;
        or_refused(cancelled, "not_cancelled")?;
        or_refused(access.forget_maker(code).await, "not_cancelled")?;
        self.shared.tell_channels();
        Ok(())
    }

    pub async fn set_inviting(&self, policy: Option<pb::InvitePolicy>) -> Result<(), Refusal> {
        self.check_owner()?;
        self.members()?;
        let policy = or_refused(Policy::parse(policy), "invalid_policy")?;
        let set = self.shared.access.set_inviting(policy).await;
        or_refused(set, "not_saved")?;
        self.shared.tell_channels();
        Ok(())
    }

    /// Takes someone's access to everything here.
    pub async fn remove(&self, user: &[u8]) -> Result<(), Refusal> {
        self.check_owner()?;
        let user = parse_user(user)?;
        let shared = &self.shared;
        let standing = shared.standing(&user);
        if standing == Standing::Owner {
            return refuse("not_allowed", "owners cannot be removed");
        }
        let members = self.members()?;
        if !shared.is_welcome(&user) {
            return refuse("not_removed", "that is not a member");
        }
        // They could otherwise stay as a guest, or return with an earlier invite
        // of either kind.
        or_refused(shared.access.revoke_all(&user).await, "not_removed")?;
        let removed = members.remove(&user, SystemTime::now()).await;
        or_refused(removed, "not_removed")?;
        shared.enforce();
        drop(or_unsaved(shared.recent.forget(&user).await)?);
        Ok(())
    }

    async fn describe_member(
        &self,
        user: User,
        alias: String,
    ) -> Result<pb::ServerMember, Refusal> {
        let standing = self.shared.standing(&user);
        let handle = match &self.shared.directory {
            Some(directory) => or_unsaved(directory.name(&user).await)?,
            None => None,
        };
        Ok(pb::ServerMember {
            user: user.to_vec().into(),
            alias,
            owner: standing == Standing::Owner,
            guest: standing == Standing::Outsider,
            handle: handle.unwrap_or_default(),
        })
    }

    pub async fn list_members(&self) -> Result<(), Refusal> {
        self.check_owner()?;
        let list = self.members()?;
        let (members, mut owners) = list.users();
        for owner in &self.shared.config.owners {
            owners.entry(*owner).or_default();
        }
        let guests = self.shared.access.granted().into_iter();
        let guests = guests.filter(|it| self.shared.standing(it) == Standing::Outsider);
        let mut people: Vec<_> = owners.into_iter().collect();
        for (user, alias) in members {
            if !people.iter().any(|(it, _)| *it == user) {
                people.push((user, alias));
            }
        }
        people.extend(guests.map(|it| (it, String::new())));
        let mut described = Vec::new();
        for (user, alias) in people {
            described.push(self.describe_member(user, alias).await?);
        }
        let invites = list.invites(SystemTime::now()).into_iter().map(describe);
        self.answer(Body::MemberList(pb::MemberList {
            members: described,
            invites: invites.collect(),
            inviting: Some(self.shared.access.inviting().describe()),
        }));
        Ok(())
    }

    fn check_channel(&self, name: &str) -> Result<(), Refusal> {
        check_name(name)?;
        let hub = self.shared.hub.lock().unwrap();
        let is_tower = name == CHANNEL && hub.object(CHANNEL, LAYOUT).is_some();
        if is_private(name) || is_tower || crate::recent::is_invite(name) {
            return refuse("not_allowed", "that is not a channel");
        }
        Ok(())
    }

    pub async fn set_channel(&self, update: pb::ChannelSet) -> Result<(), Refusal> {
        self.check_owner()?;
        let name = &update.name;
        let shared = &self.shared;
        let _in_order = shared.saving.lock().await;
        self.check_channel(name)?;
        let is_room = shared.rooms(&shared.hub.lock().unwrap()).contains(name);
        if update.create_only && (is_room || update.remove || !crate::recent::ordinary(name)) {
            return refuse("not_allowed", "cannot create that channel");
        }
        if is_room && (update.private || update.remove) {
            let message = "everyone who belongs to this server can enter that channel. \
                           Make another one instead.";
            return refuse("not_allowed", message);
        }
        if update.remove {
            return self.remove_channel(name).await;
        }
        let policy = or_refused(Policy::parse(update.inviting), "invalid_policy")?;
        let set = shared
            .access
            .set_channel(name, update.private, policy, update.create_only);
        or_refused(set.await, "not_saved")?;
        shared.enforce();
        if shared.recent.remove_channel(name).await.is_err() {
            eprintln!("channel saved, but could not clean up obsolete shortcuts");
        }
        Ok(())
    }

    async fn remove_channel(&self, name: &str) -> Result<(), Refusal> {
        let shared = &self.shared;
        // First, as anyone may use the name afterwards. Nobody can write there
        // while this holds the lock.
        let history = self.history(name).await?;
        let _closed = match history {
            Some(history) => Some(or_unsaved(history.clear().await)?),
            None => None,
        };
        or_unsaved(shared.recent.remove_channel(name).await)?;
        or_refused(shared.access.remove_channel(name).await, "not_saved")?;
        let gone = shared.hub.lock().unwrap().evict(name, |_| false);
        shared.silence(gone);
        shared.tell_channels();
        Ok(())
    }

    /// Tells an owner who may enter a channel.
    pub async fn show_channel(&self, name: &str) -> Result<(), Refusal> {
        self.check_owner()?;
        self.check_channel(name)?;
        let mut channel = self.shared.access.channel(name).unwrap_or_default();
        channel.tidy(SystemTime::now());
        let members = self.shared.config.members.as_ref();
        let (members, owners) = members.map(|it| it.users()).unwrap_or_default();
        let mut people = Vec::new();
        for user in channel.grants.keys() {
            let alias = members.get(user).or_else(|| owners.get(user));
            let alias = alias.cloned().unwrap_or_default();
            people.push(self.describe_member(*user, alias).await?);
        }
        let invites = channel.invites.iter();
        let invites = invites.map(|(code, it)| describe_invite(name, code.clone(), it));
        self.answer(Body::ChannelAccess(pb::ChannelAccess {
            name: name.into(),
            private: channel.private,
            inviting: Some(channel.inviting.describe()),
            people,
            invites: invites.collect(),
        }));
        Ok(())
    }

    pub async fn revoke(&self, name: &str, user: &[u8]) -> Result<(), Refusal> {
        let user = match user {
            [] => self.member.user,
            user => parse_user(user)?,
        };
        let is_own = user == self.member.user;
        if !is_own {
            self.check_owner()?;
        }
        let revoked = self.shared.access.revoke(name, &user, !is_own).await;
        or_refused(revoked, "not_revoked")?;
        self.shared.enforce();
        or_unsaved(self.shared.recent.remove(name, &user).await)?;
        Ok(())
    }
}

pub fn describe(invite: Open) -> pb::Invite {
    let expires = invite.expires.duration_since(UNIX_EPOCH);
    pb::Invite {
        code: invite.code,
        expires_ms: expires.unwrap_or_default().as_millis() as u64,
        people: invite.people,
        ..Default::default()
    }
}
