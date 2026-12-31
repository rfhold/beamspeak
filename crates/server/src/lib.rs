//! BeamSpeak server: login, channels, text, positions and voice.
//!
//! Voice normally goes through the relay, so participants never learn each
//! other's IP address. Without a relay, the server only introduces them to
//! each other and they connect directly.
//!
//! Connections are plain `ws://`. Put a TLS proxy in front for anything
//! beyond localhost or a trusted network.

mod access;
mod agents;
mod calls;
mod connection;
mod consent;
mod contacts;
mod doors;
mod files;
mod forget;
pub mod gateway;
mod history;
mod hub;
mod manage;
mod mcp;
mod members;
mod people;
mod recent;
mod rules;
mod talk;
mod trust;

use std::collections::HashSet;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use beamspeak_protocol::{Body, IceServer, ObjectPublish, TextEvent};
use beamspeak_relay::{Entrance, PlayerId, Relay, Video};
use beamspeak_store::{ABSENT, Store};
use beamspeak_tower::{CHANNEL, LAYOUT, Layout};
use ed25519_dalek::VerifyingKey;
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;

use access::Access;
use agents::Agents;
use calls::Calls;
use connection::{Refusal, refuse};
use consent::Consents;
use files::Files;
use gateway::Gateway;
use history::Histories;
use hub::Hub;
use mcp::Bodies;
pub use members::Members;
use people::{Directory, is_private};
pub use rules::{Allowed, Permissions};
pub use trust::Trust;

#[derive(Clone, Default)]
pub struct Config {
    pub trust: Trust,
    /// Of those whom `trust` admits, only these and the owners may enter. The
    /// owners can invite more.
    pub members: Option<Arc<Members>>,
    /// Where users get passes, for clients to show.
    pub accounts: String,
    /// How many clients may be connected. `None` for any number.
    pub max_clients: Option<usize>,
    /// Where clients connect to, as [`beamspeak_protocol::address`] writes
    /// it. Without any, clients must use this machine's IP addresses.
    pub addresses: Vec<String>,
    /// Without it, voice goes directly between participants. Clients turn
    /// that down unless their users allow it.
    pub relay: Option<beamspeak_relay::Config>,
    /// Where clients reach this machine for what people share in voice, which
    /// needs a port of its own and the relay. Without it, nobody can share.
    pub video: Option<SocketAddr>,
    /// STUN and TURN servers handed to clients, for direct voice.
    pub ice_servers: Vec<IceServer>,
    /// Lets clients reach other servers without showing them their address.
    pub gateway: Option<gateway::Config>,
    /// Servers, as in `addresses`, through which users may log in here.
    /// `None` for any, or for none if not everyone may join, since whoever runs
    /// such a server can act as those users.
    pub trusted_gateways: Option<Vec<String>>,
    /// Things that everyone in a scope shares.
    pub objects: Vec<Object>,
    /// Where to keep those that last, and messages.
    pub store: Option<Store>,
    /// Users who may change every object.
    pub owners: HashSet<[u8; 32]>,
    /// Words in lower case that nobody may use here.
    pub refused_words: HashSet<String>,
    /// Asked before an object gets a new value, given its name and that, and
    /// about those from the store. An error prevents it. Otherwise this may return new
    /// [`gateway::Config::neighbors`].
    pub on_change: Option<OnChange>,
    /// What people may do until an owner decides.
    pub rules: Permissions,
    /// The folder for files in messages, which also need a store. Without it,
    /// nobody can send any.
    pub files: Option<PathBuf>,
    /// How long calls ring. `None` for the usual time.
    pub ring: Option<Duration>,
}

pub type OnChange = Arc<dyn Fn(&str, &[u8]) -> Result<Option<Vec<String>>> + Send + Sync>;

/// Something shared, such as a map or the state of a lift. The server does
/// not look inside.
#[derive(Debug, Clone)]
pub struct Object {
    pub scope: String,
    pub name: String,
    /// To begin with, unless the store has a later one.
    pub value: Vec<u8>,
    /// Whether to keep it in [`Config::store`].
    pub lasts: bool,
    /// Whether only the owners may change it.
    pub owners_only: bool,
    /// Whether everyone connected sees it, in the scope or not, other than guests
    /// of a channel.
    pub everywhere: bool,
}

impl Object {
    fn key(&self) -> String {
        format!("object.{}.{}", self.scope, self.name)
    }

    async fn load(&self, store: Option<&Store>) -> Result<Vec<u8>> {
        let Some(store) = store.filter(|_| self.lasts) else {
            return Ok(self.value.clone());
        };
        let key = self.key();
        store.put(&key, &self.value, ABSENT, None).await?;
        let entry = store.get(&key).await?;
        Ok(entry.map_or_else(|| self.value.clone(), |it| it.value))
    }
}

impl Config {
    fn accepts_gateway(&self, address: &str) -> bool {
        let open = matches!(self.trust, Trust::Anyone) && self.members.is_none();
        match &self.trusted_gateways {
            _ if address.is_empty() => true,
            Some(trusted) => trusted.iter().any(|it| it == address),
            None => open,
        }
    }

    /// Those who vouch for accounts.
    fn issuers(&self) -> &[VerifyingKey] {
        match &self.trust {
            Trust::Only { issuers, .. } => issuers,
            Trust::Anyone => &[],
        }
    }

    /// Whether that is the URL of this server.
    fn is_here(&self, url: &str) -> bool {
        beamspeak_protocol::address(url).is_some_and(|it| self.addresses.contains(&it))
    }

    fn is_owner(&self, user: &[u8; 32]) -> bool {
        let owns = |members: &Arc<Members>| members.is_owner(user);
        self.owners.contains(user) || self.members.as_ref().is_some_and(owns)
    }

    fn check_words(&self, text: &str) -> Result<(), Refusal> {
        let mut words = text.split(|it: char| !it.is_alphanumeric());
        if words.any(|it| self.refused_words.contains(&it.to_lowercase())) {
            return refuse(
                "refused_word",
                "this server does not allow one of those words",
            );
        }
        Ok(())
    }

    /// How far utterances carry between people with a position.
    fn range(&self) -> f32 {
        self.relay
            .as_ref()
            .map_or(f32::INFINITY, |relay| relay.rules.range)
    }
}

pub struct Server {
    listener: TcpListener,
    shared: Arc<Shared>,
}

struct Shared {
    config: Config,
    hub: Mutex<Hub>,
    relay: Option<Relay>,
    video: Option<Arc<Video>>,
    gateway: Option<Gateway>,
    /// How many people the relay lets one hear at once.
    voices: u32,
    last_voice_id: AtomicU32,
    /// Orders object writes and keeps layout checks atomic with channel edits.
    saving: tokio::sync::Mutex<()>,
    histories: Option<Histories>,
    access: Access,
    recent: recent::Recent,
    consents: Consents,
    calls: Calls,
    rules: Mutex<Permissions>,
    files: Option<Files>,
    /// Only with a store, as people are written to while they are away.
    directory: Option<Directory>,
    agents: Agents,
    bodies: Bodies,
}

impl Shared {
    /// The relay's number for something new to hear or watch.
    fn next_voice_id(&self) -> PlayerId {
        self.last_voice_id.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Ends someone's connections to the relay.
    fn hang_up(&self, voice_id: PlayerId) {
        if let Some(relay) = &self.relay {
            relay.leave(voice_id);
        }
        if let Some(video) = &self.video {
            video.leave(voice_id);
        }
    }

    /// Sends messages of one scope to everyone who may read it.
    async fn announce(&self, scope: &str, news: Vec<TextEvent>) -> Result<()> {
        let people = match &self.directory {
            Some(directory) if is_private(scope) => Some(directory.people(scope).await?),
            _ => None,
        };
        let hub = self.hub.lock().unwrap();
        for event in news {
            match &people {
                Some(people) => hub.tell_people(people, Body::TextEvent(event)),
                None => hub.say(event),
            }
        }
        Ok(())
    }

    /// Changes an object for everyone, if `id` may do that.
    async fn change_object(&self, update: ObjectPublish, id: &str) -> Result<(), Refusal> {
        let standing = |user: &[u8; 32]| self.standing(user);
        self.hub.lock().unwrap().may_change(&update, id, standing)?;
        let is_layout = (&*update.scope, &*update.name) == (CHANNEL, LAYOUT);
        let mut objects = self.config.objects.iter();
        let object = objects.find(|it| (&it.scope, &it.name) == (&update.scope, &update.name));
        let lasting = object.filter(|it| it.lasts).zip(self.config.store.as_ref());
        let _in_order = if is_layout || lasting.is_some() {
            Some(self.saving.lock().await)
        } else {
            None
        };
        if is_layout
            && let Ok(layout) = Layout::parse(&update.value)
            && let Some(name) = self
                .own_rooms(&layout)
                .iter()
                .find(|it| self.access.is_private(it))
        {
            // Everyone in the tower would see and hear it.
            let message = format!("#{name} is private, so it cannot be a room of the tower");
            return refuse("invalid_object", message);
        }
        let mut neighbors = None;
        if let Some(on_change) = &self.config.on_change {
            neighbors = match on_change(&update.name, &update.value) {
                Ok(neighbors) => neighbors,
                Err(err) => return refuse("invalid_object", format!("{err:#}")),
            };
        }
        if let Some((object, store)) = lasting
            && let Err(err) = store.set(&object.key(), &update.value).await
        {
            eprintln!("cannot save {}: {err:#}", object.name);
            return refuse("not_saved", "the server cannot save that");
        }
        if let (Some(neighbors), Some(gateway)) = (neighbors, &self.gateway) {
            gateway.set_neighbors(neighbors);
        }
        self.hub.lock().unwrap().change_object(update, standing);
        if is_layout {
            self.tell_channels();
        }
        Ok(())
    }
}

impl Server {
    pub async fn bind(addr: SocketAddr, config: Config) -> Result<Self> {
        anyhow::ensure!(
            config.accounts.is_empty()
                || beamspeak_protocol::account_address(&config.accounts).is_some(),
            "the account service needs HTTPS outside localhost"
        );
        // First, as voice does without a TCP port that is taken.
        let listener = TcpListener::bind(addr).await?;
        let voices = config.relay.as_ref().map_or(0, |relay| relay.rules.slots);
        let video = config.video.filter(|_| config.relay.is_some());
        let video = video.map(Video::start).transpose()?.map(Arc::new);
        let mut hub = Hub::new(config.range(), video.clone());
        let mut neighbors = None;
        for object in &config.objects {
            let value = object.load(config.store.as_ref()).await?;
            if let Some(on_change) = &config.on_change {
                let found = on_change(&object.name, &value);
                let found = found.with_context(|| format!("the stored {}", object.name))?;
                neighbors = found.or(neighbors);
            }
            let shared = hub::Object {
                value,
                changed: Instant::now(),
                owners_only: object.owners_only,
                everywhere: object.everywhere,
            };
            hub.add_object(object.scope.clone(), object.name.clone(), shared);
        }
        let gateway = match config.gateway.clone() {
            Some(config) => Some(Gateway::start(config).await?),
            None => None,
        };
        if let (Some(neighbors), Some(gateway)) = (neighbors, &gateway) {
            gateway.set_neighbors(neighbors);
        }
        let files = match (config.files.clone(), config.store.clone()) {
            (Some(folder), Some(store)) => Some(Files::open(folder, store).await?),
            _ => None,
        };
        let rules = Permissions::load(config.store.as_ref(), config.rules).await?;
        let shared = Shared {
            gateway,
            relay: config.relay.clone().map(Relay::start).transpose()?,
            video,
            voices: voices as u32,
            last_voice_id: AtomicU32::new(0),
            saving: Default::default(),
            histories: config.store.clone().map(Histories::new),
            access: Access::open(config.store.clone()).await?,
            recent: recent::Recent::open(config.store.as_ref()).await?,
            consents: Consents::default(),
            calls: Calls::default(),
            rules: Mutex::new(rules),
            files,
            agents: Agents::default(),
            bodies: Bodies::default(),
            directory: config.store.clone().map(Directory::new),
            config,
            hub: Mutex::new(hub),
        };
        Ok(Self {
            listener,
            shared: Arc::new(shared),
        })
    }

    pub fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// Where voice goes. Empty without a relay.
    pub fn voice_entrances(&self) -> &[Entrance] {
        self.shared.relay.as_ref().map_or(&[], Relay::entrances)
    }

    /// Where goes what people share, if they can.
    pub fn video_entrance(&self) -> Option<Entrance> {
        self.shared.video.as_ref().map(|it| it.entrance())
    }

    /// Where voice for other servers goes, if this is a gateway.
    pub fn gateway_entrance(&self) -> Option<Entrance> {
        self.shared.gateway.as_ref().map(Gateway::entrance)
    }

    /// Serves until dropped, which disconnects everyone.
    pub async fn run(self) {
        let mut connections = JoinSet::new();
        let mut chores = JoinSet::new();
        chores.spawn(forget::run(Arc::clone(&self.shared)));
        chores.spawn(files::run(Arc::clone(&self.shared)));
        loop {
            tokio::select! {
                accepted = self.listener.accept() => match accepted {
                    // They try again later.
                    Ok(_) if self.shared.config.max_clients.is_some_and(|max| connections.len() >= max) => {}
                    Ok((tcp, _)) => {
                        connections.spawn(welcome(tcp, Arc::clone(&self.shared)));
                    }
                    Err(err) => {
                        // Usually too many open files, which passes.
                        eprintln!("cannot accept connections: {err}");
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                },
                Some(_) = connections.join_next() => {}
            }
        }
    }
}

/// Serves a client or an agent, both of which come to the same port.
async fn welcome(tcp: TcpStream, shared: Arc<Shared>) {
    match tokio::time::timeout(connection::LOGIN_TIMEOUT, mcp::is_meant(&tcp)).await {
        Ok(true) => mcp::serve(tcp, shared).await,
        Ok(false) => connection::serve(tcp, shared).await,
        Err(_) => {}
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
