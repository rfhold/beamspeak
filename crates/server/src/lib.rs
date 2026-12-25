//! BeamSpeak server: login, channels, text, positions and voice.
//!
//! Voice normally goes through the relay, so participants never learn each
//! other's IP address. Without a relay, the server only introduces them to
//! each other and they connect directly.
//!
//! Connections are plain `ws://`. Put a TLS proxy in front for anything
//! beyond localhost or a trusted network.

mod connection;
pub mod gateway;
mod hub;
mod members;
mod trust;

use std::collections::HashSet;
use std::net::SocketAddr;
use std::sync::atomic::AtomicU32;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use anyhow::Result;
use beamspeak_protocol::IceServer;
use beamspeak_relay::{Entrance, Relay};
use tokio::net::TcpListener;
use tokio::task::JoinSet;

use connection::{Refusal, refuse};
use gateway::Gateway;
use hub::Hub;
pub use members::Members;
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
    /// Users who may change every object.
    pub owners: HashSet<[u8; 32]>,
    /// Asked before an object gets a new value, given its name and that. An
    /// error prevents it. Otherwise this may return new
    /// [`gateway::Config::neighbors`].
    pub on_change: Option<OnChange>,
}

pub type OnChange = Arc<dyn Fn(&str, &[u8]) -> Result<Option<Vec<String>>> + Send + Sync>;

/// Something shared, such as a map or the state of a lift. The server does
/// not look inside.
#[derive(Debug, Clone)]
pub struct Object {
    pub scope: String,
    pub name: String,
    pub value: Vec<u8>,
    /// Whether only the owners may change it.
    pub owners_only: bool,
    /// Whether everyone connected sees it, in the scope or not.
    pub everywhere: bool,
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

    /// Who holds this key, if they may use this server. And until when, if that
    /// is limited. This may use up their invite.
    fn admit(
        &self,
        key: &[u8; 32],
        address: &str,
        pass: &[u8],
        invite: &str,
    ) -> Result<([u8; 32], Option<SystemTime>), Refusal> {
        let (user, expires) = self.trust.admit(key, address, pass)?;
        if !self.is_welcome(&user) {
            let Some(members) = self.members.as_ref().filter(|_| !invite.is_empty()) else {
                return refuse("invite_required", "you need an invite to this server");
            };
            if let Err(err) = members.redeem(invite, &user, SystemTime::now()) {
                return refuse("invalid_invite", err.to_string());
            }
        }
        Ok((user, expires))
    }

    fn is_welcome(&self, user: &[u8; 32]) -> bool {
        let known = |members: &Arc<Members>| members.contains(user);
        self.members.as_ref().is_none_or(known) || self.owners.contains(user)
    }

    fn is_owner(&self, user: &[u8; 32]) -> bool {
        let owns = |members: &Arc<Members>| members.is_owner(user);
        self.owners.contains(user) || self.members.as_ref().is_some_and(owns)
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
    gateway: Option<Gateway>,
    /// How many people the relay lets one hear at once.
    voices: u32,
    last_voice_id: AtomicU32,
}

impl Shared {
    fn approve(&self, name: &str, value: &[u8]) -> Result<(), Refusal> {
        let Some(on_change) = &self.config.on_change else {
            return Ok(());
        };
        match on_change(name, value) {
            Ok(neighbors) => {
                if let (Some(neighbors), Some(gateway)) = (neighbors, &self.gateway) {
                    gateway.set_neighbors(neighbors);
                }
                Ok(())
            }
            Err(err) => refuse("invalid_object", format!("{err:#}")),
        }
    }
}

impl Server {
    pub async fn bind(addr: SocketAddr, config: Config) -> Result<Self> {
        // First, as voice does without a TCP port that is taken.
        let listener = TcpListener::bind(addr).await?;
        let voices = config.relay.as_ref().map_or(0, |relay| relay.rules.slots);
        let mut hub = Hub::default();
        for object in &config.objects {
            let shared = hub::Object {
                value: object.value.clone(),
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
        let shared = Shared {
            gateway,
            relay: config.relay.clone().map(Relay::start).transpose()?,
            voices: voices as u32,
            last_voice_id: AtomicU32::new(0),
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

    /// Where voice for other servers goes, if this is a gateway.
    pub fn gateway_entrance(&self) -> Option<Entrance> {
        self.shared.gateway.as_ref().map(Gateway::entrance)
    }

    /// Serves until dropped, which disconnects everyone.
    pub async fn run(self) {
        let mut connections = JoinSet::new();
        loop {
            tokio::select! {
                accepted = self.listener.accept() => match accepted {
                    // They try again later.
                    Ok(_) if self.shared.config.max_clients.is_some_and(|max| connections.len() >= max) => {}
                    Ok((tcp, _)) => {
                        connections.spawn(connection::serve(tcp, Arc::clone(&self.shared)));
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

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
