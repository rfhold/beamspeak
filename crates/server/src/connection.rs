//! One client's connection, from login to goodbye.

use std::collections::{BTreeSet, HashMap};
use std::future::pending;
use std::net::SocketAddr;
use std::ops::RangeInclusive;
use std::pin::pin;
use std::sync::atomic::Ordering;
use std::sync::{Arc, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use beamspeak_protocol as pb;
use beamspeak_protocol::{Body, Envelope, MAX_TEXT_BYTES, Message, Signal};
use ed25519_dalek::{Signature, VerifyingKey};
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use tokio::net::TcpStream;
use tokio::time::{Instant, interval, interval_at, sleep, timeout};
use tokio_tungstenite::tungstenite::Message as Frame;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::{WebSocketStream, accept_async_with_config};
use uuid::Uuid;

use crate::Shared;
use crate::gateway::Tunnel;
use crate::history::{self, Keep};
use crate::hub::{Hub, Member, Outbox, Queues, encode};
use crate::people::{Directory, People, Principal, is_inbox, is_private};
use crate::trust::Admitted;

/// How long someone who was removed can stay at most.
const MEMBER_CHECK: Duration = Duration::from_secs(2);
const LOGIN_TIMEOUT: Duration = Duration::from_secs(10);
/// Tells clients who have nothing to say from those who are gone.
pub const PING_INTERVAL: Duration = Duration::from_secs(5);
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const FLUSH_TIMEOUT: Duration = Duration::from_secs(5);
pub const MAX_MESSAGE_BYTES: usize = 256 * 1024;
const WRITE_BATCH: usize = 64;
const MAX_NAME_BYTES: usize = 128;
const MAX_SCOPES: usize = 64;
const MAX_TUNNELS: usize = 24;
/// In one conversation.
const MAX_PEOPLE: usize = 10;
/// How many people one message can mention.
const MAX_MENTIONS: usize = 20;
const MAX_OBJECT_BYTES: usize = 64 * 1024;
/// From a minute to ten years.
const KEEP_SECONDS: RangeInclusive<u64> = 60..=10 * 366 * 24 * 60 * 60;
const MESSAGES_PER_SECOND: f64 = 100.0;
const MESSAGE_BURST: f64 = 300.0;

type Socket = WebSocketStream<TcpStream>;

/// Why something was turned down, as told to the client.
#[derive(Debug)]
pub struct Refusal {
    code: &'static str,
    message: String,
}

pub fn refuse<T>(code: &'static str, message: impl Into<String>) -> Result<T, Refusal> {
    let message = message.into();
    Err(Refusal { code, message })
}

impl From<Refusal> for Body {
    fn from(refusal: Refusal) -> Self {
        Body::Error(pb::Error {
            code: refusal.code.into(),
            message: refusal.message,
        })
    }
}

pub async fn serve(tcp: TcpStream, shared: Arc<Shared>) {
    // Voice setup and positions are small and urgent.
    let _ = tcp.set_nodelay(true);
    let limits = WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_MESSAGE_BYTES));
    let Ok(local) = tcp.local_addr() else {
        return;
    };
    let accepting = accept_async_with_config(tcp, Some(limits));
    let Ok(Ok(socket)) = timeout(LOGIN_TIMEOUT, accepting).await else {
        return;
    };
    let (sink, stream) = socket.split();
    let (outbox, queues) = Outbox::new();
    let overflow = outbox.overflow();

    let mut writer = pin!(write(sink, queues));
    tokio::select! {
        () = converse(Inbox(stream), outbox, shared, local) => {}
        () = &mut writer => return,
        () = overflow.notified() => return,
    }
    // No outbox is left by now, so the writer ends once everything is sent.
    let _ = timeout(FLUSH_TIMEOUT, writer).await;
}

async fn write(mut sink: SplitSink<Socket, Frame>, mut queues: Queues) {
    let mut ping = interval_at(Instant::now() + PING_INTERVAL, PING_INTERVAL);
    let mut waiting = Vec::new();
    loop {
        tokio::select! {
            biased;
            batch = queues.main.recv() => match batch {
                Some(batch) => waiting.push(batch),
                None => {
                    let _ = sink.close().await;
                    return;
                }
            },
            Some(batch) = queues.tunnels.recv() => waiting.push(batch),
            _ = ping.tick() => waiting.push(vec![
                Frame::Ping(Default::default()),
                encode(0, Body::Heartbeat(pb::Heartbeat {})),
            ]),
        }
        while waiting.len() < WRITE_BATCH
            && let Ok(batch) = queues.main.try_recv()
        {
            waiting.push(batch);
        }
        // Whatever is waiting leaves together, which saves system calls.
        for frame in waiting.drain(..).flatten() {
            if sink.feed(frame).await.is_err() {
                return;
            }
        }
        if sink.flush().await.is_err() {
            return;
        }
    }
}

/// Talks to the client until it leaves or breaks the rules.
async fn converse(mut inbox: Inbox, outbox: Outbox, shared: Arc<Shared>, local: SocketAddr) {
    let login = timeout(LOGIN_TIMEOUT, login(&mut inbox, &outbox, shared, local));
    let result = match login.await {
        Ok(Ok(Some(client))) => client.run(inbox).await,
        Ok(Err(refusal)) => Err(refusal),
        Ok(Ok(None)) | Err(_) => Ok(()),
    };
    if let Err(refusal) = result {
        outbox.send(0, refusal.into());
    }
}

struct Inbox(SplitStream<Socket>);

impl Inbox {
    /// The next request, or `None` once the client has left.
    async fn next(&mut self) -> Result<Option<(u64, Body)>, Refusal> {
        loop {
            let Ok(frame) = timeout(IDLE_TIMEOUT, self.0.next()).await else {
                return Ok(None);
            };
            match frame {
                Some(Ok(Frame::Binary(bytes))) => {
                    let envelope = Envelope::decode(bytes).unwrap_or_default();
                    return match envelope.body {
                        Some(body) => Ok(Some((envelope.request_id, body))),
                        None => refuse("malformed", "that is not a BeamSpeak message"),
                    };
                }
                // The WebSocket library answers pings.
                Some(Ok(Frame::Ping(_) | Frame::Pong(_))) => {}
                Some(Ok(Frame::Close(_)) | Err(_)) | None => return Ok(None),
                Some(Ok(_)) => return refuse("malformed", "messages must be binary"),
            }
        }
    }
}

/// Has the client prove that it holds the key it claims.
async fn login(
    inbox: &mut Inbox,
    outbox: &Outbox,
    shared: Arc<Shared>,
    local: SocketAddr,
) -> Result<Option<Client>, Refusal> {
    let (request_id, hello) = match inbox.next().await? {
        Some((request_id, Body::ClientHello(hello))) => (request_id, hello),
        Some(_) => return refuse("unauthenticated", "log in first"),
        None => return Ok(None),
    };
    if !hello.supported_versions.contains(&pb::VERSION) {
        let message = format!("this server speaks version {}", pb::VERSION);
        return refuse("unsupported_version", message);
    }
    let Ok(public_key) = VerifyingKey::try_from(hello.public_key.as_ref()) else {
        return refuse("invalid_key", "that is not an Ed25519 public key");
    };
    let mut challenge = [0; 32];
    if getrandom::fill(&mut challenge).is_err() {
        return refuse("internal", "the server has no randomness");
    }
    let hello = pb::ServerHello {
        version: pb::VERSION,
        capabilities: Vec::new(),
        challenge: challenge.to_vec().into(),
        accounts: shared.config.accounts.clone(),
    };
    outbox.send(request_id, Body::ServerHello(hello));

    let (request_id, proof) = match inbox.next().await? {
        Some((request_id, Body::AuthProof(proof))) => (request_id, proof),
        Some(_) => return refuse("unauthenticated", "log in first"),
        None => return Ok(None),
    };
    let payload = pb::login_payload(
        &proof.address,
        &proof.gateway,
        &challenge,
        public_key.as_bytes(),
    );
    let verified = Signature::from_slice(&proof.signature)
        .and_then(|signature| public_key.verify_strict(&payload, &signature));
    if verified.is_err() {
        return refuse("invalid_signature", "the login signature is wrong");
    }
    if !is_ours(&proof.address, &shared.config.addresses, local) {
        let message = "this server does not go by the address you connected to; \
                       whoever runs it can add that with --public-url";
        return refuse("wrong_address", message);
    }
    if !shared.config.accepts_gateway(&proof.gateway) {
        let message = "this server does not accept logins through that server; \
                       whoever runs it can change that with --trust-gateway";
        return refuse("untrusted_gateway", message);
    }
    let key = public_key.to_bytes();
    let Admitted {
        user,
        name,
        expires,
    } = shared
        .config
        .admit(&key, &proof.address, &proof.pass, &proof.invite)
        .await?;
    let mut handle = String::new();
    if let (Some(name), Some(directory)) = (name, &shared.directory) {
        // Without it, they can still talk to whoever is there.
        match directory.meet(&user, &name).await {
            Ok(()) => handle = name,
            Err(err) => eprintln!("cannot remember {name}: {err:#}"),
        }
    }
    let inbox = match handle.is_empty() {
        true => String::new(),
        false => Principal::person(user).inbox(),
    };

    let id = Uuid::new_v4().to_string();
    let ready = pb::SessionReady {
        participant_id: id.clone(),
        session_id: Uuid::new_v4().to_string(),
        ice_servers: shared.config.ice_servers.clone(),
        relayed_voices: shared.voices,
        can_invite: shared.config.members.is_some() && shared.config.is_owner(&user),
        user: user.to_vec().into(),
        handle: handle.clone(),
        inbox,
    };
    outbox.send(request_id, Body::SessionReady(ready));
    let voice_id = shared.last_voice_id.fetch_add(1, Ordering::Relaxed) + 1;
    let mut member = Member::new(id, user, voice_id, outbox.clone());
    member.handle = handle;
    let is_owner = shared.config.is_owner(&user);
    shared.hub.lock().unwrap().connect(&member, is_owner);
    Ok(Some(Client {
        member,
        scopes: BTreeSet::new(),
        voice_scope: None,
        tunnels: HashMap::new(),
        key,
        address: proof.address,
        expires,
        shared,
    }))
}

/// Whether a user who connected to `address` meant this server. If not, they
/// are being impersonated by the server they did connect to.
fn is_ours(address: &str, public: &[String], local: SocketAddr) -> bool {
    if !public.is_empty() {
        return public.iter().any(|ours| ours == address);
    }
    let (ip, port) = (local.ip().to_canonical(), local.port());
    address == SocketAddr::new(ip, port).to_string()
        || ip.is_loopback() && address == format!("localhost:{port}")
}

/// A logged-in client. Dropping it leaves every scope.
struct Client {
    member: Member,
    scopes: BTreeSet<String>,
    /// Where they are in voice.
    voice_scope: Option<String>,
    /// Connections to other servers.
    tunnels: HashMap<u32, Tunnel>,
    key: [u8; 32],
    /// The name the client knows this server by.
    address: String,
    /// When their pass does.
    expires: Option<SystemTime>,
    shared: Arc<Shared>,
}

impl Drop for Client {
    fn drop(&mut self) {
        let mut hub = self.shared.hub.lock().unwrap();
        for scope in &self.scopes {
            hub.leave(scope, &self.member.id);
        }
        hub.disconnect(&self.member.id);
        drop(hub);
        if let Some(relay) = &self.shared.relay {
            relay.leave(self.member.voice_id);
        }
    }
}

impl Client {
    async fn run(mut self, mut inbox: Inbox) -> Result<(), Refusal> {
        let mut limiter = RateLimiter::new();
        let mut check = interval(MEMBER_CHECK);
        loop {
            let request = tokio::select! {
                request = inbox.next() => request?,
                _ = check.tick() => {
                    if self.shared.config.is_welcome(&self.member.user) {
                        continue;
                    }
                    return refuse("removed", "you are no longer a member of this server");
                }
                () = until(self.expires) => return refuse("pass_expired", "your pass has expired"),
            };
            let Some((request_id, body)) = request else {
                return Ok(());
            };
            // Poses are frequent and soon replaced, so only errors reply.
            let quiet = matches!(body, Body::SpatialUpdate(_) | Body::GatewayData(_));
            // The other server has its own limits.
            let result = if matches!(body, Body::GatewayData(_)) || limiter.allow() {
                self.handle(body).await
            } else {
                refuse("rate_limited", "slow down")
            };
            let outbox = &self.member.outbox;
            match result {
                Ok(()) if quiet => {}
                Ok(()) => outbox.send(request_id, Body::Ack(pb::Ack {})),
                Err(refusal) => outbox.send(request_id, refusal.into()),
            }
        }
    }

    async fn handle(&mut self, body: Body) -> Result<(), Refusal> {
        match body {
            Body::GatewayOpen(pb::GatewayOpen { tunnel, url }) => self.open_tunnel(tunnel, &url),
            Body::GatewayData(data) => self.send_through(data),
            Body::GatewayClose(pb::GatewayClose { tunnel, .. }) => {
                self.tunnels.remove(&tunnel);
            }
            Body::PassRenewal(pb::PassRenewal { pass }) => {
                let config = &self.shared.config;
                let admitted = config.admit(&self.key, &self.address, &pass, "").await?;
                if admitted.user != self.member.user {
                    return refuse("other_user", "that pass belongs to another account");
                }
                self.expires = admitted.expires;
            }
            Body::InviteCreate(_) => self.invite().await?,
            Body::InviteCancel(pb::InviteCancel { code }) => self.cancel_invite(&code).await?,
            Body::MemberRemove(pb::MemberRemove { user }) => self.remove(&user).await?,
            Body::MembersRequest(_) => self.list_members()?,
            Body::Profile(profile) => {
                self.publish(Body::Profile(profile))?;
                if let Some(members) = &self.shared.config.members {
                    // Only the list of members lacks it if this fails.
                    let Member { user, alias, .. } = &self.member;
                    let _ = members.set_alias(user, alias, SystemTime::now()).await;
                }
            }
            Body::ObjectPublish(update) => {
                if update.value.len() > MAX_OBJECT_BYTES {
                    return refuse("invalid_object", "that is too large");
                }
                self.shared.change_object(update, &self.member.id).await?;
            }
            Body::Subscribe(pb::Subscribe { scope, .. }) => self.enter(scope).await?,
            Body::TextPublish(pb::TextPublish { scope, text }) => self.say(&scope, text).await?,
            Body::DirectOpen(pb::DirectOpen { people }) => self.open_direct(&people).await?,
            Body::DirectsRequest(_) => self.list_directs().await?,
            Body::KeepPublish(update) => self.keep(update).await?,
            Body::HistoryRequest(request) => self.show_history(request).await?,
            Body::RtcSignal(signal) if self.shared.relay.is_some() => {
                self.connect_voice(&signal)?;
            }
            body => self.publish(body)?,
        }
        Ok(())
    }

    /// Handles what concerns others in the same scopes.
    fn publish(&mut self, body: Body) -> Result<(), Refusal> {
        let shared = Arc::clone(&self.shared);
        let mut hub = shared.hub.lock().unwrap();
        let id = &self.member.id;
        match body {
            Body::Unsubscribe(pb::Unsubscribe { scope, .. }) => {
                if self.scopes.remove(&scope) {
                    hub.leave(&scope, id);
                    if self.voice_scope.as_ref() == Some(&scope) {
                        self.voice_scope = None;
                        // Their connection stays, as they may be on their way
                        // to another scope.
                        self.place(hub);
                    }
                }
                Ok(())
            }
            Body::Profile(pb::Profile { alias }) => {
                if pb::clean_alias(&alias) != alias {
                    return refuse(
                        "invalid_alias",
                        "that alias is too long or has odd characters",
                    );
                }
                self.member.alias = alias;
                for scope in &self.scopes {
                    hub.rename(scope, id, &self.member.alias);
                }
                Ok(())
            }
            Body::SpatialUpdate(update) => {
                if !is_finite(&update) {
                    return refuse("invalid_pose", "a pose needs finite numbers");
                }
                hub.update_pose(id, update)?;
                self.place(hub);
                Ok(())
            }
            Body::VoicePublish(pb::VoicePublish {
                scope,
                stream_id,
                volume,
            }) => {
                check_name(&stream_id)?;
                if volume.is_some_and(|volume| !(0.0..=1.0).contains(&volume)) {
                    return refuse("invalid_volume", "volume goes from 0 to 1");
                }
                hub.start_voice(&scope, id, stream_id, volume)?;
                let previous = self.voice_scope.replace(scope.clone());
                if let Some(previous) = previous.filter(|previous| *previous != scope) {
                    hub.stop_voice(&previous, id);
                }
                self.place(hub);
                Ok(())
            }
            Body::VoiceStop(_) => {
                if let Some(scope) = self.voice_scope.take() {
                    hub.stop_voice(&scope, id);
                }
                drop(hub);
                if let Some(relay) = &shared.relay {
                    relay.leave(self.member.voice_id);
                }
                Ok(())
            }
            Body::UtterancePublish(update) => {
                check_text(&update.text)?;
                hub.utter(update, id, shared.config.range())
            }
            Body::RtcSignal(signal) => hub.pass_on(&self.scopes, id, signal),
            _ => refuse("unexpected", "clients do not send that"),
        }
    }
}

/// Channels and what is said there.
impl Client {
    async fn enter(&mut self, scope: String) -> Result<(), Refusal> {
        check_name(&scope)?;
        if self.scopes.contains(&scope) {
            return Ok(());
        }
        if self.scopes.len() == MAX_SCOPES {
            return refuse("too_many_scopes", "leave another scope first");
        }
        let is_private = is_private(&scope);
        if is_private && !self.people(&scope).await?.contains(&self.principal()) {
            return refuse("not_allowed", "that is private");
        }
        // Held to the end, so that no message comes before the event. Without
        // the store, they can at least talk.
        let mut history = self.history(&scope).await.unwrap_or_default();
        let shared = &self.shared;
        let is_owner = shared.config.is_owner(&self.member.user);
        let member = self.member.clone();
        shared.hub.lock().unwrap().join(&scope, member, is_owner);
        if let Some(history) = &mut history {
            let event = pb::KeepEvent {
                writable: is_owner || is_private,
                ..describe_keep(&scope, history)
            };
            self.member.outbox.send(0, Body::KeepEvent(event));
        }
        self.scopes.insert(scope);
        Ok(())
    }

    async fn say(&self, scope: &str, text: String) -> Result<(), Refusal> {
        check_text(&text)?;
        if is_inbox(scope) {
            return refuse("not_allowed", "mention someone, or write to them");
        }
        let hub = &self.shared.hub;
        // Before the store has to do anything for them.
        let is_there = self.scopes.contains(scope);
        let mut history = match is_there {
            true => self.history(scope).await?,
            false => None,
        };
        let id = &self.member.id;
        let event = hub.lock().unwrap().message(scope, id, text, now_ms())?;
        // Those whom it reaches elsewhere may not know the sender either.
        let event = pb::TextEvent {
            user: self.member.user.to_vec().into(),
            alias: self.member.alias.clone(),
            ..event
        };
        let people = match is_private(scope) {
            true => Some(self.people(scope).await?),
            false => None,
        };
        let copy = event.clone();
        let keeps = history.as_mut().is_some_and(|it| it.keep().on);
        let news = match history.as_mut().filter(|_| keeps) {
            // Locked until everyone has it, so that numbers arrive in order.
            Some(history) => or_unsaved(history.add(event).await)?,
            None => vec![event],
        };
        {
            let hub = hub.lock().unwrap();
            for event in news {
                match &people {
                    Some(people) => hub.tell_people(people, Body::TextEvent(event)),
                    None => hub.say(event),
                }
            }
        }
        drop(history);
        self.mention(copy, people).await;
        Ok(())
    }

    /// Copies a message to those it mentions. It has been said already, so
    /// failures are only for the log.
    async fn mention(&self, event: pb::TextEvent, people: Option<People>) {
        let (Some(directory), Some(histories)) = (&self.shared.directory, &self.shared.histories)
        else {
            return;
        };
        let handles = pb::mentions(&event.text).into_iter().take(MAX_MENTIONS);
        for handle in handles {
            let copied = async {
                let Some(principal) = directory.find(handle).await? else {
                    return Ok(());
                };
                let may_read = match &people {
                    Some(people) => people.contains(&principal),
                    None => self.shared.config.is_welcome(&principal.user),
                };
                if !may_read || principal == self.principal() {
                    return Ok(());
                }
                let copy = pb::TextEvent {
                    scope: principal.inbox(),
                    origin: event.scope.clone(),
                    ..event.clone()
                };
                let mut inbox = histories.open(&copy.scope, now_ms()).await?;
                let news = match inbox.keep().on {
                    true => inbox.add(copy).await?,
                    false => vec![copy],
                };
                let hub = self.shared.hub.lock().unwrap();
                for copy in news {
                    hub.tell_people(std::slice::from_ref(&principal), Body::TextEvent(copy));
                }
                anyhow::Ok(())
            };
            if let Err(err) = copied.await {
                eprintln!("cannot copy a message to {handle}: {err:#}");
            }
        }
    }

    fn principal(&self) -> Principal {
        Principal::person(self.member.user)
    }

    fn directory(&self) -> Result<&Directory, Refusal> {
        match &self.shared.directory {
            None => refuse("no_store", "this server has nowhere to keep conversations"),
            Some(_) if self.member.handle.is_empty() => {
                refuse("no_handle", "you need an account with a name for that")
            }
            Some(directory) => Ok(directory),
        }
    }

    /// Who may enter a private scope.
    async fn people(&self, scope: &str) -> Result<People, Refusal> {
        or_unsaved(self.directory()?.people(scope).await)
    }

    async fn open_direct(&self, handles: &[String]) -> Result<(), Refusal> {
        let directory = self.directory()?;
        if handles.len() >= MAX_PEOPLE {
            let message = format!("a conversation has room for {MAX_PEOPLE} people");
            return refuse("too_many_people", message);
        }
        let mut people = vec![self.principal()];
        for handle in handles {
            let found = or_unsaved(directory.find(handle).await)?;
            let found = found.filter(|it| self.shared.config.is_welcome(&it.user));
            let Some(found) = found else {
                let message = format!("nobody here goes by @{handle}");
                return refuse("unknown_person", message);
            };
            people.push(found);
        }
        if people.iter().all(|it| *it == people[0]) {
            return refuse("nobody_else", "name someone to write to");
        }
        let (scope, people, is_new) = or_unsaved(directory.open(people).await)?;
        let direct = Body::Direct(self.describe_direct(&scope).await?);
        if is_new {
            let hub = self.shared.hub.lock().unwrap();
            hub.tell_people(&people, direct);
        } else {
            self.member.outbox.send(0, direct);
        }
        Ok(())
    }

    async fn describe_direct(&self, scope: &str) -> Result<pb::Direct, Refusal> {
        let directory = self.directory()?;
        let mut people = Vec::new();
        for principal in &*self.people(scope).await? {
            people.push(pb::Person {
                user: principal.user.to_vec().into(),
                handle: or_unsaved(directory.handle(principal).await)?,
            });
        }
        let scope = scope.into();
        Ok(pb::Direct { scope, people })
    }

    async fn list_directs(&self) -> Result<(), Refusal> {
        let mut directs = Vec::new();
        for scope in or_unsaved(self.directory()?.talks(&self.principal()).await)? {
            let direct = self.describe_direct(&scope).await?;
            // Opening one may have failed halfway.
            if !direct.people.is_empty() {
                directs.push(direct);
            }
        }
        let list = Body::DirectList(pb::DirectList { directs });
        self.member.outbox.send(0, list);
        Ok(())
    }

    async fn keep(&self, update: pb::KeepPublish) -> Result<(), Refusal> {
        let pb::KeepPublish {
            scope,
            keep,
            seconds,
        } = update;
        // Whoever is in a private one may decide.
        let is_private = is_private(&scope);
        if !is_private && !self.shared.config.is_owner(&self.member.user) {
            return refuse("not_allowed", "only the server's owners may do that");
        }
        if !self.scopes.contains(&scope) {
            return refuse("not_subscribed", "enter that channel first");
        }
        if seconds != 0 && !KEEP_SECONDS.contains(&seconds) {
            return refuse("invalid_limit", "that is too short or too long");
        }
        let Some(mut history) = self.history(&scope).await? else {
            return refuse("no_store", "this server has nowhere to keep messages");
        };
        let shared = Arc::clone(&self.shared);
        // Goes on even if the client leaves.
        let change = tokio::spawn(async move {
            let seconds = if keep { seconds } else { 0 };
            let keep = Keep { on: keep, seconds };
            let result = history.set_keep(keep, now_ms()).await;
            let event = describe_keep(&scope, &mut history);
            let is_owner = |user: &[u8; 32]| is_private || shared.config.is_owner(user);
            shared.hub.lock().unwrap().tell_keep(&event, is_owner);
            result
        });
        or_unsaved(change.await.map_err(Into::into).flatten())
    }

    async fn show_history(&self, request: pb::HistoryRequest) -> Result<(), Refusal> {
        let pb::HistoryRequest {
            scope,
            after,
            before,
        } = request;
        if !self.scopes.contains(&scope) {
            return refuse("not_subscribed", "enter that channel first");
        }
        let (messages, more) = match self.history(&scope).await? {
            Some(mut history) => or_unsaved(history.page(after, before, now_ms()).await)?,
            None => (Vec::new(), false),
        };
        let history = pb::History {
            scope,
            messages,
            more,
        };
        self.member.outbox.send(0, Body::History(history));
        Ok(())
    }

    /// `None` if this server cannot keep messages.
    async fn history(&self, scope: &str) -> Result<Option<history::Open>, Refusal> {
        match &self.shared.histories {
            Some(histories) => or_unsaved(histories.open(scope, now_ms()).await).map(Some),
            None => Ok(None),
        }
    }
}

fn describe_keep(scope: &str, history: &mut history::Open) -> pb::KeepEvent {
    let Keep { on, seconds } = history.keep();
    pb::KeepEvent {
        scope: scope.into(),
        keep: on,
        seconds,
        writable: false,
        newest: history.newest(),
    }
}

fn or_unsaved<T>(result: anyhow::Result<T>) -> Result<T, Refusal> {
    result.or_else(|err| {
        eprintln!("cannot use the message store: {err:#}");
        refuse("not_saved", "the server cannot reach its stored messages")
    })
}

impl Client {
    /// The members, for an owner to change.
    fn members(&self) -> Result<&crate::Members, Refusal> {
        let config = &self.shared.config;
        match &config.members {
            None => refuse("not_allowed", "anyone may join this server"),
            Some(_) if !config.is_owner(&self.member.user) => {
                refuse("not_allowed", "only the server's owners may do that")
            }
            Some(members) => Ok(members),
        }
    }

    /// Their connections end by themselves, at the next check.
    async fn remove(&self, user: &[u8]) -> Result<(), Refusal> {
        let members = self.members()?;
        let Ok(user) = <[u8; 32]>::try_from(user) else {
            return refuse("invalid_user", "that is not a user");
        };
        if self.shared.config.is_owner(&user) {
            return refuse("not_allowed", "owners cannot be removed");
        }
        match members.remove(&user, SystemTime::now()).await {
            Ok(()) => Ok(()),
            Err(err) => refuse("not_removed", err.to_string()),
        }
    }

    async fn invite(&self) -> Result<(), Refusal> {
        match self.members()?.invite(SystemTime::now()).await {
            Ok(invite) => {
                self.member.outbox.send(0, Body::Invite(describe(invite)));
                Ok(())
            }
            Err(err) => refuse("no_invite", err.to_string()),
        }
    }

    async fn cancel_invite(&self, code: &str) -> Result<(), Refusal> {
        match self.members()?.cancel(code, SystemTime::now()).await {
            Ok(()) => Ok(()),
            Err(err) => refuse("not_cancelled", err.to_string()),
        }
    }

    fn list_members(&self) -> Result<(), Refusal> {
        let list = self.members()?;
        let present = self.shared.hub.lock().unwrap().users();
        let (members, mut owners) = list.users();
        for owner in &self.shared.config.owners {
            owners.entry(*owner).or_default();
        }
        let members = members
            .into_iter()
            .filter(|(it, _)| !owners.contains_key(it));
        let members: Vec<_> = members.map(|(user, alias)| (user, alias, false)).collect();
        let owners = owners.into_iter().map(|(user, alias)| (user, alias, true));
        let describe_user = |(user, alias, owner): ([u8; 32], String, bool)| {
            let now = present.get(&user);
            pb::ServerMember {
                user: user.to_vec().into(),
                alias: now.filter(|it| !it.is_empty()).cloned().unwrap_or(alias),
                owner,
                present: now.is_some(),
            }
        };
        let list = pb::MemberList {
            members: owners.chain(members).map(describe_user).collect(),
            invites: list
                .invites(SystemTime::now())
                .into_iter()
                .map(describe)
                .collect(),
        };
        self.member.outbox.send(0, Body::MemberList(list));
        Ok(())
    }

    /// Connects to another server for the client.
    fn open_tunnel(&mut self, tunnel: u32, url: &str) {
        self.tunnels.retain(|_, tunnel| tunnel.is_open());
        if self.tunnels.len() == MAX_TUNNELS {
            return self.refuse_tunnel(tunnel, "too many connections to other servers");
        }
        let gateway = self.shared.gateway.as_ref();
        let outbox = self.member.outbox.clone();
        match gateway.and_then(|gateway| gateway.open(tunnel, url, outbox)) {
            Some(opened) => drop(self.tunnels.insert(tunnel, opened)),
            None => self.refuse_tunnel(tunnel, "this server does not connect to that one"),
        }
    }

    fn send_through(&mut self, pb::GatewayData { tunnel, envelope }: pb::GatewayData) {
        // Closed tunnels may still be used until the client learns.
        if let Some(open) = self.tunnels.get(&tunnel)
            && !open.send(envelope)
            && open.is_open()
        {
            self.tunnels.remove(&tunnel);
            self.refuse_tunnel(tunnel, "the other server is too slow");
        }
    }

    fn refuse_tunnel(&self, tunnel: u32, reason: &str) {
        let reason = reason.into();
        let close = pb::GatewayClose { tunnel, reason };
        self.member.outbox.send(0, Body::GatewayClose(close));
    }

    /// Tells the relay where this client is now, if in voice at all.
    fn place(&self, hub: MutexGuard<Hub>) {
        let Some(relay) = &self.shared.relay else {
            return;
        };
        let scope = self.voice_scope.as_ref();
        let place = scope.and_then(|scope| hub.place(scope, &self.member.id));
        // The relay may be busy, which should not hold up everyone else.
        drop(hub);
        relay.update(|crowd| match place {
            Some(place) => crowd.place(self.member.voice_id, place),
            None => crowd.remove(self.member.voice_id),
        });
    }

    /// Answers an offer to connect to the relay.
    fn connect_voice(&self, signal: &pb::RtcSignal) -> Result<(), Refusal> {
        // Passing it on would show them each other's IP addresses.
        if !signal.to_participant_id.is_empty() {
            return refuse("relayed", "voice on this server goes through its relay");
        }
        let Some(Signal::OfferSdp(offer)) = &signal.signal else {
            return refuse("invalid_signal", "the relay only answers offers");
        };
        if self.voice_scope.is_none() {
            return refuse("not_in_voice", "publish a voice stream first");
        }
        let relay = self.shared.relay.as_ref();
        let answer = relay.and_then(|relay| relay.join(self.member.voice_id, offer).ok());
        let Some(answer) = answer else {
            return refuse("invalid_signal", "the relay cannot answer that offer");
        };
        let answer = pb::RtcSignal {
            signal: Some(Signal::AnswerSdp(answer)),
            ..Default::default()
        };
        self.member.outbox.send(0, Body::RtcSignal(answer));
        Ok(())
    }
}

/// Waits forever if there is no end.
async fn until(end: Option<SystemTime>) {
    match end {
        Some(end) => sleep(end.duration_since(SystemTime::now()).unwrap_or_default()).await,
        None => pending().await,
    }
}

fn check_name(name: &str) -> Result<(), Refusal> {
    if name.is_empty() || name.len() > MAX_NAME_BYTES || name.contains(char::is_control) {
        let message = format!("names must be 1 to {MAX_NAME_BYTES} printable bytes");
        return refuse("invalid_name", message);
    }
    Ok(())
}

fn check_text(text: &str) -> Result<(), Refusal> {
    if text.is_empty() || text.len() > MAX_TEXT_BYTES {
        let message = format!("text must be 1 to {MAX_TEXT_BYTES} bytes long");
        return refuse("invalid_text", message);
    }
    Ok(())
}

fn is_finite(update: &pb::SpatialUpdate) -> bool {
    let (Some(p), Some(q)) = (update.position, update.orientation) else {
        return false;
    };
    let numbers = [p.x, p.y, p.z, q.x, q.y, q.z, q.w];
    numbers.iter().all(|v| v.is_finite())
}

pub fn now_ms() -> i64 {
    let elapsed = SystemTime::now().duration_since(UNIX_EPOCH);
    elapsed.unwrap_or_default().as_millis() as i64
}

struct RateLimiter {
    allowance: f64,
    updated: Instant,
}

impl RateLimiter {
    fn new() -> Self {
        Self {
            allowance: MESSAGE_BURST,
            updated: Instant::now(),
        }
    }

    fn allow(&mut self) -> bool {
        let earned = self.updated.elapsed().as_secs_f64() * MESSAGES_PER_SECOND;
        self.updated = Instant::now();
        self.allowance = (self.allowance + earned).min(MESSAGE_BURST);
        let allowed = self.allowance >= 1.0;
        if allowed {
            self.allowance -= 1.0;
        }
        allowed
    }
}

fn describe((code, expires): (String, SystemTime)) -> pb::Invite {
    let expires = expires.duration_since(UNIX_EPOCH).unwrap_or_default();
    pb::Invite {
        code,
        expires_ms: expires.as_millis() as u64,
    }
}
