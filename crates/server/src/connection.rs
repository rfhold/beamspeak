//! One client's connection, from login to goodbye.

use std::collections::{BTreeSet, HashMap};
use std::future::pending;
use std::net::SocketAddr;
use std::pin::pin;
use std::sync::atomic::Ordering;
use std::sync::{Arc, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use beamspeak_protocol as pb;
use beamspeak_protocol::{Body, Envelope, Message, Signal};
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
use crate::members::Open;
use crate::people::{People, Principal, is_private};
use crate::talk::{Talker, check_text, or_unsaved};
use crate::trust::Admitted;

/// How long someone who was removed can stay at most.
pub const MEMBER_CHECK: Duration = Duration::from_secs(2);
pub const LOGIN_TIMEOUT: Duration = Duration::from_secs(10);
/// Tells clients who have nothing to say from those who are gone.
pub const PING_INTERVAL: Duration = Duration::from_secs(5);
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const FLUSH_TIMEOUT: Duration = Duration::from_secs(5);
pub const MAX_MESSAGE_BYTES: usize = 256 * 1024;
const WRITE_BATCH: usize = 64;
const MAX_NAME_BYTES: usize = 128;
const MAX_SCOPES: usize = 64;
const MAX_TUNNELS: usize = 24;
const MAX_OBJECT_BYTES: usize = 64 * 1024;
const MESSAGES_PER_SECOND: f64 = 100.0;
const MESSAGE_BURST: f64 = 300.0;

type Socket = WebSocketStream<TcpStream>;

/// Why something was turned down, as told to the client.
#[derive(Debug)]
pub struct Refusal {
    pub code: &'static str,
    pub message: String,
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
    let mut renamed = false;
    if let (Some(name), Some(directory)) = (name, &shared.directory) {
        // Without it, they can still talk to whoever is there.
        match directory.meet(&user, &name).await {
            Ok(changed) => {
                handle = name;
                renamed = changed;
            }
            Err(err) => eprintln!("cannot remember {name}: {err:#}"),
        }
    }
    let inbox = match handle.is_empty() {
        true => String::new(),
        false => Principal::person(user).inbox(),
    };

    let id = Uuid::new_v4().to_string();
    let voice_id = shared.last_voice_id.fetch_add(1, Ordering::Relaxed) + 1;
    let ready = pb::SessionReady {
        participant_id: id.clone(),
        voice_id,
        session_id: Uuid::new_v4().to_string(),
        ice_servers: shared.config.ice_servers.clone(),
        relayed_voices: shared.voices,
        can_invite: shared.config.members.is_some() && shared.config.is_owner(&user),
        user: user.to_vec().into(),
        handle: handle.clone(),
        inbox,
        is_owner: shared.config.is_owner(&user),
    };
    outbox.send(request_id, Body::SessionReady(ready));
    let mut member = Member::new(id, user, voice_id, outbox.clone());
    member.handle = handle;
    let is_owner = shared.config.is_owner(&user);
    let talker = Talker { member, shared };
    if renamed {
        talker.refresh_handles().await?;
    }
    talker
        .shared
        .hub
        .lock()
        .unwrap()
        .connect(&talker.member, is_owner);
    match talker.block_list().await {
        Ok(Some(list)) => outbox.send(0, Body::BlockList(list)),
        Ok(None) => {}
        Err(err) => eprintln!("cannot tell whom someone has blocked: {err:#}"),
    }
    Ok(Some(Client {
        talker,
        scopes: BTreeSet::new(),
        people: HashMap::new(),
        voice_scope: None,
        tunnels: HashMap::new(),
        key,
        address: proof.address,
        expires,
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
    talker: Talker,
    scopes: BTreeSet<String>,
    /// Who else is in the private ones among those.
    people: HashMap<String, People>,
    /// Where they are in voice.
    voice_scope: Option<String>,
    /// Connections to other servers.
    tunnels: HashMap<u32, Tunnel>,
    key: [u8; 32],
    /// The name the client knows this server by.
    address: String,
    /// When their pass does.
    expires: Option<SystemTime>,
}

impl Drop for Client {
    fn drop(&mut self) {
        let mut hub = self.talker.shared.hub.lock().unwrap();
        for scope in &self.scopes {
            hub.leave(scope, &self.talker.member.id);
        }
        if let Some(scope) = &self.voice_scope {
            self.tell_call(&hub, scope);
        }
        hub.disconnect(&self.talker.member.id);
        drop(hub);
        if let Some(relay) = &self.talker.shared.relay {
            relay.leave(self.talker.member.voice_id);
        }
    }
}

impl Client {
    async fn run(mut self, mut inbox: Inbox) -> Result<(), Refusal> {
        let mut limiter = RateLimiter::new(MESSAGES_PER_SECOND, MESSAGE_BURST);
        let mut check = interval(MEMBER_CHECK);
        loop {
            let request = tokio::select! {
                request = inbox.next() => request?,
                _ = check.tick() => {
                    if self.talker.shared.config.is_welcome(&self.talker.member.user) {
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
            let outbox = &self.talker.member.outbox;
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
                let config = &self.talker.shared.config;
                let admitted = config.admit(&self.key, &self.address, &pass, "").await?;
                if admitted.user != self.talker.member.user {
                    return refuse("other_user", "that pass belongs to another account");
                }
                if let Some(name) = admitted.name
                    && !self.talker.member.handle.is_empty()
                    && self.talker.member.handle != name
                {
                    let directory = self.talker.directory()?;
                    or_unsaved(directory.meet(&admitted.user, &name).await)?;
                    self.talker.member.handle = name;
                    self.talker.refresh_handles().await?;
                    let mut hub = self.talker.shared.hub.lock().unwrap();
                    for scope in &self.scopes {
                        hub.rename(scope, &self.talker.member);
                        if self.voice_scope.as_ref() == Some(scope) {
                            self.tell_call(&hub, scope);
                        }
                    }
                }
                self.expires = admitted.expires;
            }
            Body::InviteCreate(pb::InviteCreate { people }) => self.invite(people).await?,
            Body::InviteCancel(pb::InviteCancel { code }) => self.cancel_invite(&code).await?,
            Body::MemberRemove(pb::MemberRemove { user }) => self.remove(&user).await?,
            Body::MembersRequest(_) => self.list_members()?,
            Body::Profile(profile) => {
                self.publish(Body::Profile(profile))?;
                if let Some(members) = &self.talker.shared.config.members {
                    // Only the list of members lacks it if this fails.
                    let Member { user, alias, .. } = &self.talker.member;
                    let _ = members.set_alias(user, alias, SystemTime::now()).await;
                }
            }
            Body::ObjectPublish(update) => {
                if update.value.len() > MAX_OBJECT_BYTES {
                    return refuse("invalid_object", "that is too large");
                }
                self.talker
                    .shared
                    .change_object(update, &self.talker.member.id)
                    .await?;
            }
            Body::Subscribe(pb::Subscribe { scope, .. }) => self.enter(scope).await?,
            Body::TextPublish(pb::TextPublish { scope, text }) => {
                if !self.scopes.contains(&scope) {
                    return refuse("not_in_scope", "subscribe to that scope first");
                }
                self.talker.say(&scope, text).await?;
            }
            Body::SealedText(sealed) => {
                self.check_there(&sealed.scope)?;
                self.talker.say_sealed(sealed).await?;
            }
            Body::DirectOpen(pb::DirectOpen { people }) => {
                let direct = self.talker.open_direct(&people).await?;
                self.talker.member.outbox.send(0, Body::Direct(direct));
            }
            Body::DirectsRequest(_) => {
                let directs = self.talker.directs().await?;
                let hub = self.talker.shared.hub.lock().unwrap();
                let calls = directs.iter().map(|it| hub.call(&it.scope));
                let calls: Vec<_> = calls.filter(|it| !it.talking.is_empty()).collect();
                drop(hub);
                let list = Body::DirectList(pb::DirectList { directs });
                self.talker.member.outbox.send(0, list);
                for call in calls {
                    self.talker.member.outbox.send(0, Body::DirectCall(call));
                }
            }
            Body::DirectRead(pb::DirectRead { scope, number }) => {
                self.talker.read(&scope, number).await?;
            }
            Body::TextErase(pb::TextErase { scope, number }) => {
                self.check_there(&scope)?;
                self.talker.erase(&scope, number).await?;
            }
            Body::Block(pb::Block { user, blocked }) => {
                self.talker.block(parse_user(&user)?, blocked).await?;
            }
            Body::Report(report) => self.talker.report(report).await?,
            Body::KeepPublish(update) => {
                self.check_there(&update.scope)?;
                self.talker.keep(update).await?;
            }
            Body::HistoryRequest(request) => self.show_history(request).await?,
            Body::RtcSignal(signal) if self.talker.shared.relay.is_some() => {
                self.connect_voice(&signal)?;
            }
            body => self.publish(body)?,
        }
        Ok(())
    }

    /// Handles what concerns others in the same scopes.
    fn publish(&mut self, body: Body) -> Result<(), Refusal> {
        let shared = Arc::clone(&self.talker.shared);
        let mut hub = shared.hub.lock().unwrap();
        let id = &self.talker.member.id;
        match body {
            Body::Unsubscribe(pb::Unsubscribe { scope, .. }) => {
                if self.scopes.remove(&scope) {
                    hub.leave(&scope, id);
                    if self.voice_scope.as_ref() == Some(&scope) {
                        self.voice_scope = None;
                        self.tell_call(&hub, &scope);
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
                shared.config.check_words(&alias)?;
                self.talker.member.alias = alias;
                for scope in &self.scopes {
                    hub.rename(scope, &self.talker.member);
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
                muted,
            }) => {
                check_name(&stream_id)?;
                if volume.is_some_and(|volume| !(0.0..=1.0).contains(&volume)) {
                    return refuse("invalid_volume", "volume goes from 0 to 1");
                }
                hub.start_voice(&scope, id, stream_id, volume, muted)?;
                let previous = self.voice_scope.replace(scope.clone());
                if let Some(previous) = previous.filter(|previous| *previous != scope) {
                    hub.stop_voice(&previous, id);
                    self.tell_call(&hub, &previous);
                }
                self.tell_call(&hub, &scope);
                self.place(hub);
                Ok(())
            }
            Body::VoiceStop(_) => {
                if let Some(scope) = self.voice_scope.take() {
                    hub.stop_voice(&scope, id);
                    self.tell_call(&hub, &scope);
                }
                drop(hub);
                if let Some(relay) = &shared.relay {
                    relay.leave(self.talker.member.voice_id);
                }
                Ok(())
            }
            Body::VoiceKey(key) => hub.voice_key(id, key),
            Body::VoiceShare(share) => hub.voice_share(id, share),
            Body::VoiceShares(batch) => {
                if batch.shares.len() > pb::SHARE_BATCH {
                    return refuse("invalid_voice_share", "too many recipients");
                }
                for share in batch.shares {
                    // A listener can leave while the rest are still joining.
                    if let Err(problem) = hub.voice_share(id, share)
                        && problem.code != "not_in_scope"
                    {
                        return Err(problem);
                    }
                }
                Ok(())
            }
            Body::UtterancePublish(update) => {
                match (&update.caption, update.spoken) {
                    (Some(caption), true)
                        if update.text.is_empty()
                            && caption.sequence > 0
                            && caption.signature.len() == 64
                            && (41..=pb::MAX_TEXT_BYTES + 40)
                                .contains(&caption.ciphertext.len()) => {}
                    (None, false) => {
                        check_text(&update.text)?;
                        shared.config.check_words(&update.text)?;
                    }
                    _ => return refuse("invalid_caption", "captions must be encrypted"),
                }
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
        if self.scopes.contains(&scope) {
            return Ok(());
        }
        if self.scopes.len() == MAX_SCOPES {
            return refuse("too_many_scopes", "leave another scope first");
        }
        self.talker.check_entry(&scope).await?;
        if is_private(&scope) {
            let people = self.talker.people(&scope).await?;
            self.people.insert(scope.clone(), people);
        }
        // Held to the end, so that no message comes before the event. Without
        // the store, they can at least talk.
        let mut history = self.talker.history(&scope).await.unwrap_or_default();
        let shared = &self.talker.shared;
        let is_owner = shared.config.is_owner(&self.talker.member.user);
        let member = self.talker.member.clone();
        shared.hub.lock().unwrap().join(&scope, member, is_owner);
        if let Some(history) = &mut history {
            let event = pb::KeepEvent {
                writable: is_owner || is_private(&scope),
                ..describe_keep(&scope, history)
            };
            self.talker.member.outbox.send(0, Body::KeepEvent(event));
        }
        self.scopes.insert(scope);
        Ok(())
    }

    /// Tells the people of a conversation who is in voice there.
    fn tell_call(&self, hub: &Hub, scope: &str) {
        if let Some(people) = self.people.get(scope) {
            hub.tell_people(people, Body::DirectCall(hub.call(scope)));
        }
    }

    fn check_there(&self, scope: &str) -> Result<(), Refusal> {
        if self.scopes.contains(scope) {
            return Ok(());
        }
        refuse("not_subscribed", "enter that channel first")
    }

    async fn show_history(&self, request: pb::HistoryRequest) -> Result<(), Refusal> {
        let pb::HistoryRequest {
            scope,
            after,
            before,
        } = request;
        self.check_there(&scope)?;
        let (messages, more) = match self.talker.history(&scope).await? {
            Some(mut history) => or_unsaved(history.page(after, before, now_ms()).await)?,
            None => (Vec::new(), false),
        };
        let history = pb::History {
            scope,
            messages,
            more,
        };
        self.talker.member.outbox.send(0, Body::History(history));
        Ok(())
    }
}

pub fn describe_keep(scope: &str, history: &mut history::Open) -> pb::KeepEvent {
    let Keep { on, seconds } = history.keep();
    pb::KeepEvent {
        scope: scope.into(),
        keep: on,
        seconds,
        writable: false,
        newest: history.newest(),
    }
}

impl Client {
    /// The members, for an owner to change.
    fn members(&self) -> Result<&crate::Members, Refusal> {
        let config = &self.talker.shared.config;
        match &config.members {
            None => refuse("not_allowed", "anyone may join this server"),
            Some(_) if !config.is_owner(&self.talker.member.user) => {
                refuse("not_allowed", "only the server's owners may do that")
            }
            Some(members) => Ok(members),
        }
    }

    /// Their connections end by themselves, at the next check.
    async fn remove(&self, user: &[u8]) -> Result<(), Refusal> {
        let members = self.members()?;
        let user = parse_user(user)?;
        if self.talker.shared.config.is_owner(&user) {
            return refuse("not_allowed", "owners cannot be removed");
        }
        match members.remove(&user, SystemTime::now()).await {
            Ok(()) => Ok(()),
            Err(err) => refuse("not_removed", err.to_string()),
        }
    }

    async fn invite(&self, people: u32) -> Result<(), Refusal> {
        let made = self.members()?.invite(people.max(1), SystemTime::now());
        match made.await {
            Ok(invite) => {
                self.talker
                    .member
                    .outbox
                    .send(0, Body::Invite(describe(invite)));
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
        let present = self.talker.shared.hub.lock().unwrap().users();
        let (members, mut owners) = list.users();
        for owner in &self.talker.shared.config.owners {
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
        self.talker.member.outbox.send(0, Body::MemberList(list));
        Ok(())
    }

    /// Connects to another server for the client.
    fn open_tunnel(&mut self, tunnel: u32, url: &str) {
        self.tunnels.retain(|_, tunnel| tunnel.is_open());
        if self.tunnels.len() == MAX_TUNNELS {
            return self.refuse_tunnel(tunnel, "too many connections to other servers");
        }
        let gateway = self.talker.shared.gateway.as_ref();
        let outbox = self.talker.member.outbox.clone();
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
        self.talker.member.outbox.send(0, Body::GatewayClose(close));
    }

    /// Tells the relay where this client is now, if in voice at all.
    fn place(&self, hub: MutexGuard<Hub>) {
        let Some(relay) = &self.talker.shared.relay else {
            return;
        };
        let scope = self.voice_scope.as_ref();
        let place = scope.and_then(|scope| hub.place(scope, &self.talker.member.id));
        // The relay may be busy, which should not hold up everyone else.
        drop(hub);
        relay.update(|crowd| match place {
            Some(place) => crowd.place(self.talker.member.voice_id, place),
            None => crowd.remove(self.talker.member.voice_id),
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
        let relay = self.talker.shared.relay.as_ref();
        let answer = relay.and_then(|relay| relay.join(self.talker.member.voice_id, offer).ok());
        let Some(answer) = answer else {
            return refuse("invalid_signal", "the relay cannot answer that offer");
        };
        let answer = pb::RtcSignal {
            signal: Some(Signal::AnswerSdp(answer)),
            ..Default::default()
        };
        self.talker.member.outbox.send(0, Body::RtcSignal(answer));
        Ok(())
    }
}

pub fn parse_user(user: &[u8]) -> Result<[u8; 32], Refusal> {
    match user.try_into() {
        Ok(user) => Ok(user),
        Err(_) => refuse("invalid_user", "that is not a user"),
    }
}

/// Waits forever if there is no end.
pub async fn until(end: Option<SystemTime>) {
    match end {
        Some(end) => sleep(end.duration_since(SystemTime::now()).unwrap_or_default()).await,
        None => pending().await,
    }
}

pub fn check_name(name: &str) -> Result<(), Refusal> {
    if name.is_empty() || name.len() > MAX_NAME_BYTES || name.contains(char::is_control) {
        let message = format!("names must be 1 to {MAX_NAME_BYTES} printable bytes");
        return refuse("invalid_name", message);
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

pub struct RateLimiter {
    per_second: f64,
    burst: f64,
    allowance: f64,
    updated: Instant,
}

impl RateLimiter {
    pub fn new(per_second: f64, burst: f64) -> Self {
        Self {
            per_second,
            burst,
            allowance: burst,
            updated: Instant::now(),
        }
    }

    /// Whether nothing has happened for so long that it may be forgotten.
    pub fn is_idle(&self) -> bool {
        let earned = self.updated.elapsed().as_secs_f64() * self.per_second;
        self.allowance + earned >= self.burst
    }

    pub fn allow(&mut self) -> bool {
        let earned = self.updated.elapsed().as_secs_f64() * self.per_second;
        self.updated = Instant::now();
        self.allowance = (self.allowance + earned).min(self.burst);
        let allowed = self.allowance >= 1.0;
        if allowed {
            self.allowance -= 1.0;
        }
        allowed
    }
}

fn describe(invite: Open) -> pb::Invite {
    let expires = invite
        .expires
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    pb::Invite {
        code: invite.code,
        expires_ms: expires.as_millis() as u64,
        people: invite.people,
    }
}
