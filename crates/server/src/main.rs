use std::collections::HashSet;
use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, ensure};
use beamspeak_protocol::IceServer;
use beamspeak_relay::Rules;
use beamspeak_server::{Config, Members, Object, OnChange, Server, Trust, gateway};
use beamspeak_tower::{CHANNEL, HEARING, LAYOUT, LIFT, Layout, Lift};
use clap::{Parser, value_parser};
use ed25519_dalek::VerifyingKey;
use tokio::net::TcpListener;
use tower_http::services::ServeDir;

/// BeamSpeak server
#[derive(Parser)]
#[command(version)]
struct Args {
    /// Address for clients to connect to.
    #[arg(default_value = "127.0.0.1:8080")]
    addr: SocketAddr,

    /// Admit only the public keys in this file, one per line in hexadecimal.
    /// Without it anyone may join.
    #[arg(long)]
    allowlist: Option<PathBuf>,

    /// Admit only the owners and whoever they invite. This file keeps the list,
    /// and is created if missing. Until someone owns the server, it prints a
    /// link that makes one person its owner.
    #[arg(long, value_name = "FILE", conflicts_with = "allowlist")]
    members: Option<PathBuf>,

    /// Where users sign in to get a pass from the trusted issuer: the URL of its
    /// `beamspeak-accounts`.
    #[arg(long, value_name = "URL", requires = "issuers", default_value = "")]
    accounts: String,

    /// Turn clients away while this many are connected.
    #[arg(long, value_name = "COUNT")]
    max_clients: Option<usize>,

    /// Also admit users with a pass from the service with this public key, in
    /// hexadecimal. May be repeated.
    #[arg(long = "trust-issuer", value_name = "KEY", value_parser = Trust::parse_issuer)]
    issuers: Vec<VerifyingKey>,

    /// Where clients reach this server, such as `wss://voice.example.com`.
    /// Needed unless they connect straight to its IP address. May be repeated.
    #[arg(long = "public-url", value_name = "URL", value_parser = parse_address)]
    addresses: Vec<String>,

    /// IP address where clients reach this machine for voice, if that is not
    /// its own, such as behind a router.
    #[arg(long, value_name = "IP")]
    voice_address: Option<IpAddr>,

    /// Port for voice, over UDP and, if nothing else uses it, TCP. [default: the number of the server's TCP port]
    #[arg(long, value_name = "PORT")]
    voice_port: Option<u16>,

    /// Threads for voice, for hundreds of people talking. Each takes another
    /// UDP port, counting up.
    #[arg(long, value_name = "COUNT", default_value_t = 1)]
    voice_workers: usize,

    /// How many people someone can hear at once.
    #[arg(long, value_name = "COUNT", default_value_t = 8, value_parser = value_parser!(u8).range(1..=32))]
    voices: u8,

    /// How far voices carry between people with a position, in meters.
    /// [default: 20, or 30 with a tower]
    #[arg(long, value_name = "METERS")]
    voice_range: Option<f32>,

    /// Do not relay voice. People in voice connect to each other directly and
    /// can see each other's IP addresses, so each of them must allow it.
    #[arg(long)]
    direct_voice: bool,

    /// STUN or TURN server for direct voice: `URL` or
    /// `URL,USERNAME,CREDENTIAL`.
    #[arg(long = "ice-server", requires = "direct_voice", value_parser = parse_ice_server)]
    ice_servers: Vec<IceServer>,

    /// Offer the servers in this JSON file, which clients reach through this
    /// one. The 3D client shows them as a tower. Created if missing.
    #[arg(long, value_name = "FILE")]
    tower: Option<PathBuf>,

    /// Let the user with this public key or account id, in hexadecimal, invite
    /// others with `--members`, and choose the servers in the
    /// tower, which changes its file. May be repeated.
    #[arg(long = "owner", value_name = "KEY", value_parser = Trust::parse_user)]
    owners: Vec<[u8; 32]>,

    /// Let clients reach this server through this one, so that it never sees
    /// their IP address. May be repeated.
    #[arg(long = "gateway-to", value_name = "URL")]
    neighbors: Vec<String>,

    /// Port for voice to other servers, over UDP and TCP.
    /// [default: the one after the last voice worker's]
    #[arg(long, value_name = "PORT")]
    gateway_port: Option<u16>,

    /// Accept users who come through the server at this address, which can
    /// then act as them here. Without this, any will do if anyone may join,
    /// and otherwise none. May be repeated.
    #[arg(long = "trust-gateway", value_name = "URL", value_parser = parse_address)]
    trusted_gateways: Vec<String>,

    /// Also serve the browser client from this directory.
    #[arg(long)]
    web_dir: Option<PathBuf>,

    /// Address of the browser client.
    #[arg(long, default_value = "127.0.0.1:8081")]
    web_addr: SocketAddr,
}

fn parse_address(url: &str) -> Result<String, &'static str> {
    beamspeak_protocol::address(url).ok_or("expected ws://HOST:PORT or wss://HOST")
}

fn parse_ice_server(text: &str) -> Result<IceServer, &'static str> {
    let parts: Vec<&str> = text.splitn(3, ',').collect();
    let (url, username, credential) = match parts[..] {
        [url] => (url, "", ""),
        [url, username, credential] => (url, username, credential),
        _ => return Err("expected URL or URL,USERNAME,CREDENTIAL"),
    };
    Ok(IceServer {
        urls: vec![url.into()],
        username: username.into(),
        credential: credential.into(),
    })
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    let keys = match &args.allowlist {
        Some(path) => load_allowlist(path).with_context(|| path.display().to_string())?,
        None => HashSet::new(),
    };
    let trust = if args.allowlist.is_none() && args.issuers.is_empty() {
        if args.members.is_none() {
            println!("no allowlist, members or trusted issuer: anyone may join");
        }
        Trust::Anyone
    } else {
        let issuers = args.issuers;
        Trust::Only { keys, issuers }
    };
    let open = |path: &PathBuf| Members::open(path).with_context(|| path.display().to_string());
    let members = args.members.as_ref().map(open).transpose()?;
    let owner_code = match &members {
        Some(members) if args.owners.is_empty() => members.invite_owner()?,
        _ => None,
    };
    let public_url = args.addresses.first().map(|address| url_of(address));
    let layout = args.tower.as_ref().map(|path| {
        let url = public_url.clone();
        let url = url.unwrap_or_else(|| format!("ws://{}", args.addr));
        load_tower(path, &url).with_context(|| path.display().to_string())
    });
    let layout = layout.transpose()?;
    let on_change = args
        .tower
        .map(|path| save_tower(path, args.neighbors.clone()));
    let mut neighbors = args.neighbors;
    neighbors.extend(layout.iter().flat_map(Layout::urls));
    let voice_address = args.voice_address.unwrap_or_else(own_address);
    let voice_port = args.voice_port.unwrap_or(args.addr.port());
    let gateway_port = args.gateway_port.or_else(|| match voice_port {
        0 => Some(0),
        port => port.checked_add(args.voice_workers as u16),
    });
    let gateway = gateway::Config {
        neighbors,
        address: voice_address,
        port: gateway_port.context("--gateway-port is needed")?,
    };
    let range = if layout.is_some() {
        HEARING.falloff.far
    } else {
        20.0
    };
    let relay = beamspeak_relay::Config {
        address: voice_address,
        port: voice_port,
        workers: args.voice_workers,
        rules: Rules {
            range: args.voice_range.unwrap_or(range),
            slots: args.voices.into(),
        },
    };
    let config = Config {
        relay: (!args.direct_voice).then_some(relay),
        trust,
        members: members.map(Arc::new),
        accounts: args.accounts.trim_end_matches('/').into(),
        max_clients: args.max_clients,
        addresses: args.addresses,
        ice_servers: args.ice_servers,
        gateway: (layout.is_some() || !gateway.neighbors.is_empty()).then_some(gateway),
        trusted_gateways: (!args.trusted_gateways.is_empty()).then_some(args.trusted_gateways),
        objects: layout.as_ref().map(tower_objects).unwrap_or_default(),
        owners: args.owners.iter().copied().collect(),
        on_change,
    };
    let server = Server::bind(args.addr, config).await?;
    let addr = server.local_addr()?;
    println!("server: ws://{addr}");
    for entrance in server.voice_entrances() {
        println!("voice: {entrance}");
    }
    if let Some(entrance) = server.gateway_entrance() {
        println!("voice to other servers: {entrance}");
    }
    if !addr.ip().is_loopback() {
        println!("warning: connections are not encrypted; use a TLS proxy on untrusted networks");
    }
    if let Some(code) = owner_code {
        let server = public_url.unwrap_or_else(|| format!("ws://{addr}"));
        println!(
            "become the owner: {}",
            beamspeak_protocol::invite_link(&server, &code)
        );
    }
    if let Some(dir) = args.web_dir {
        serve_web(dir, args.web_addr).await?;
    }
    tokio::select! {
        () = server.run() => Ok(()),
        result = tokio::signal::ctrl_c() => Ok(result?),
    }
}

/// The address this machine uses on its network. Browsers refuse loopback for
/// voice, so that is only for machines without a network.
fn own_address() -> IpAddr {
    // Connecting a UDP socket sends nothing. It only picks a route.
    let route = UdpSocket::bind("0.0.0.0:0").and_then(|socket| {
        socket.connect("192.0.2.1:9")?;
        socket.local_addr()
    });
    route.map_or(Ipv4Addr::LOCALHOST.into(), |addr| addr.ip())
}

/// Where clients connect to, given what logins call that.
fn url_of(address: &str) -> String {
    match address.strip_suffix(":443") {
        Some(host) => format!("wss://{host}"),
        None => format!("ws://{address}"),
    }
}

/// Begins with only the server itself, at `url`.
fn load_tower(path: &Path, url: &str) -> Result<Layout> {
    match std::fs::read(path) {
        Ok(json) => Layout::parse(&json),
        Err(err) if err.kind() == ErrorKind::NotFound => {
            let mut layout = Layout::default();
            layout.add("", url)?;
            write_tower(path, &layout.to_json())?;
            Ok(layout)
        }
        Err(err) => Err(err.into()),
    }
}

/// Never leaves half a file behind.
fn write_tower(path: &Path, json: &[u8]) -> Result<()> {
    let draft = path.with_extension("draft");
    std::fs::write(&draft, json)?;
    Ok(std::fs::rename(&draft, path)?)
}

fn tower_objects(layout: &Layout) -> Vec<Object> {
    let object = |name: &str, value, owners_only| Object {
        scope: CHANNEL.into(),
        name: name.into(),
        value,
        owners_only,
        // The other clients list the servers.
        everywhere: owners_only,
    };
    vec![
        object(LAYOUT, layout.to_json(), true),
        object(LIFT, Lift::default().to_json(), false),
    ]
}

/// Keeps the file up to date as owners change the tower. Clients reach the
/// servers in it, and also `neighbors`.
fn save_tower(path: PathBuf, neighbors: Vec<String>) -> OnChange {
    Arc::new(move |name, value| {
        if name != LAYOUT {
            return Ok(None);
        }
        let layout = Layout::parse(value)?;
        write_tower(&path, value).map_err(|err| {
            eprintln!("cannot save {}: {err:#}", path.display());
            anyhow!("the server cannot save that")
        })?;
        Ok(Some(
            neighbors.iter().cloned().chain(layout.urls()).collect(),
        ))
    })
}

fn load_allowlist(path: &PathBuf) -> Result<HashSet<[u8; 32]>> {
    Trust::parse_keys(&std::fs::read_to_string(path)?)
}

async fn serve_web(dir: PathBuf, addr: SocketAddr) -> Result<()> {
    let index = dir.join("index.html");
    ensure!(index.is_file(), "{} is missing", index.display());
    let listener = TcpListener::bind(addr).await?;
    println!("web client: http://{}", listener.local_addr()?);
    let app = axum::Router::new().fallback_service(ServeDir::new(dir).precompressed_gzip());
    tokio::spawn(async { axum::serve(listener, app).await });
    Ok(())
}
