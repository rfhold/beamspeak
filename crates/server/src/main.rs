use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use beamspeak_protocol::IceServer;
use beamspeak_relay::Rules;
use beamspeak_server::{
    Allowed, Config, Members, Object, OnChange, Permissions, Server, Trust, gateway,
};
use beamspeak_store::{Store, Turn};
use beamspeak_tower::{CHANNEL, HEARING, LAYOUT, LIFT, Layout, Lift};
use clap::{Parser, value_parser};
use ed25519_dalek::VerifyingKey;
use tokio::net::TcpListener;
use tower_http::services::ServeDir;

/// BeamSpeak server
#[derive(Parser)]
#[command(version)]
struct Args {
    /// Local listener for clients or a TLS reverse proxy.
    #[arg(default_value = "127.0.0.1:8080", value_parser = parse_listener)]
    addr: SocketAddr,

    /// Admit only the public keys in this file, one per line in hexadecimal.
    /// Without it anyone may join.
    #[arg(long)]
    allowlist: Option<PathBuf>,

    /// Keep the members and the tower here: in a SQLite file, or on NATS, as
    /// `nats://HOST:PORT,HOST:PORT/BUCKET`. Either is created if missing.
    #[arg(long, value_name = "PLACE")]
    store: Option<String>,

    /// Admit only the owners and whoever they invite. Until someone owns the
    /// server, it prints a link that makes one person its owner. If the store
    /// has no list yet, it begins with the one in FILE.
    #[arg(
        long,
        value_name = "FILE",
        conflicts_with = "allowlist",
        requires = "store",
        num_args = 0..=1,
        require_equals = true
    )]
    members: Option<Option<PathBuf>>,

    /// Where users sign in to get a pass from the trusted issuer: the URL of its
    /// `beamspeak-accounts`.
    #[arg(long, value_name = "URL", requires = "issuers", default_value = "", value_parser = parse_accounts)]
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
    #[arg(long = "public-url", value_name = "URL", value_parser = parse_server_url)]
    public_urls: Vec<String>,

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

    /// Offer other servers, which clients reach through this one. The 3D client
    /// shows them as a tower. If the store has none yet, it begins with those
    /// in FILE, which is JSON.
    #[arg(long, value_name = "FILE", num_args = 0..=1, require_equals = true)]
    tower: Option<Option<PathBuf>>,

    /// Let the user with this public key or account id, in hexadecimal, invite
    /// others with `--members`, and choose the servers in the tower. May be
    /// repeated.
    #[arg(long = "owner", value_name = "KEY", value_parser = Trust::parse_user)]
    owners: Vec<[u8; 32]>,

    /// Refuse messages and names with any of the words in this file, one per
    /// line, whatever the case of their letters.
    #[arg(long, value_name = "FILE")]
    refuse_words: Option<PathBuf>,

    /// Keep files from messages in this folder. Without it nobody can send any.
    #[arg(long, value_name = "DIR", requires = "store")]
    files_dir: Option<PathBuf>,

    /// Who may send files until an owner decides.
    #[arg(long, value_name = "WHO", default_value = "members")]
    files: Allowed,

    /// Who may share screens, windows and cameras until an owner decides.
    #[arg(long, value_name = "WHO", default_value = "members")]
    sharing: Allowed,

    /// Let clients reach this server through this one, so that it never sees
    /// their IP address. May be repeated.
    #[arg(long = "gateway-to", value_name = "URL", value_parser = parse_server_url)]
    neighbors: Vec<String>,

    /// Port for voice to other servers, over UDP and TCP.
    /// [default: the one after the last voice worker's]
    #[arg(long, value_name = "PORT")]
    gateway_port: Option<u16>,

    /// Port for screens and cameras that people in voice share, over UDP and
    /// TCP. [default: the one after --gateway-port]
    #[arg(long, value_name = "PORT")]
    video_port: Option<u16>,

    /// Accept users who come through the server at this address, which can
    /// then act as them here. Without this, any will do if anyone may join,
    /// and otherwise none. May be repeated.
    #[arg(long = "trust-gateway", value_name = "URL", value_parser = parse_address)]
    trusted_gateways: Vec<String>,

    /// Also serve the browser client from this directory.
    #[arg(long)]
    web_dir: Option<PathBuf>,

    /// Address of the browser client.
    #[arg(long, default_value = "127.0.0.1:8081", value_parser = parse_listener)]
    web_addr: SocketAddr,
}

fn parse_address(url: &str) -> Result<String, &'static str> {
    beamspeak_protocol::connection_address(url).ok_or("expected wss://HOST or ws:// on loopback")
}

fn parse_server_url(url: &str) -> Result<String, &'static str> {
    parse_address(url)?;
    Ok(url.into())
}

fn parse_listener(input: &str) -> Result<SocketAddr, &'static str> {
    input
        .parse::<SocketAddr>()
        .ok()
        .filter(|addr| {
            addr.ip().is_loopback()
                || matches!(addr.ip(), std::net::IpAddr::V4(ip) if ip.is_private()
                    && std::env::var("BEAMSPEAK_TLS_GATEWAY_POD_IP").ok() == Some(ip.to_string()))
        })
        .ok_or("bind to loopback and use a local TLS reverse proxy for remote clients")
}

fn parse_accounts(url: &str) -> Result<String, &'static str> {
    let url = url.trim_end_matches('/');
    if !url.is_empty() {
        beamspeak_protocol::account_address(url)
            .ok_or("expected an HTTPS origin or local HTTP origin")?;
    }
    Ok(url.into())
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
    if !args.addr.ip().is_loopback() || !args.web_addr.ip().is_loopback() {
        ensure!(
            !args.public_urls.is_empty()
                && args.public_urls.iter().all(|url| url.starts_with("wss://")),
            "gateway listeners require WSS"
        );
    }
    if let Some(place) = &args.store
        && (args.public_urls.iter().any(|url| url.starts_with("wss://"))
            || args.accounts.starts_with("https://"))
    {
        Store::require_encryption(place)?;
    }
    let store = match &args.store {
        Some(place) => Some(Store::open(place).await?),
        None => None,
    };
    let mut turn = Turn::wait(store.as_ref()).await;
    let result = tokio::select! {
        result = serve(args, store) => result,
        result = turn.over() => result,
    };
    turn.end().await;
    result
}

/// Does everything, until dropped.
async fn serve(args: Args, store: Option<Store>) -> Result<()> {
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
    let refused_words = args.refuse_words.as_ref().map(|path| read(path));
    let refused_words = refused_words.transpose()?.unwrap_or_default();
    let refused_words = refused_words.lines().map(|it| it.trim().to_lowercase());
    let refused_words = refused_words.filter(|it| !it.is_empty()).collect();
    let members = match (&args.members, &store) {
        (Some(file), Some(store)) => {
            let first = file.as_ref().map(|path| read(path)).transpose()?;
            let first = first.unwrap_or_default();
            let members = Members::open(store.clone(), &first);
            Some(members.await.context("the list of members")?)
        }
        _ => None,
    };
    let owner_code = match &members {
        Some(members) if args.owners.is_empty() => members.invite_owner().await?,
        _ => None,
    };
    let public_url = args.public_urls.first().cloned();
    let layout = args.tower.as_ref().map(|file| match file {
        Some(path) => {
            let layout = Layout::parse(read(path)?.as_bytes());
            layout.with_context(|| path.display().to_string())
        }
        // Only the server itself.
        None => {
            let mut layout = Layout::default();
            let url = public_url.clone();
            let url = url.unwrap_or_else(|| format!("ws://{}", args.addr));
            layout.add("", &url).map(|()| layout)
        }
    });
    let layout = layout.transpose()?;
    if layout.is_some() && store.is_none() {
        println!("no store: changes to the tower are lost when this stops");
    }
    let mut neighbors = args.neighbors;
    let mut trusted_gateways = args.trusted_gateways;
    // Private conversations are a second connection, which clients open through
    // the server itself.
    if store.is_some() && !args.accounts.is_empty() {
        let own = public_url.clone();
        let own = own.unwrap_or_else(|| format!("ws://{}", args.addr));
        let closed = members.is_some() || !matches!(trust, Trust::Anyone);
        if closed || !trusted_gateways.is_empty() {
            trusted_gateways.extend(beamspeak_protocol::address(&own));
        }
        neighbors.push(own);
    }
    let on_change = layout.is_some().then(|| lead_to(neighbors.clone()));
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
    let video_port = args.video_port.or_else(|| match gateway.port {
        0 => Some(0),
        port => port.checked_add(1),
    });
    let video_port = video_port.context("--video-port is needed")?;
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
        video: Some((voice_address, video_port).into()),
        trust,
        members: members.map(Arc::new),
        accounts: args.accounts,
        max_clients: args.max_clients,
        addresses: args
            .public_urls
            .iter()
            .map(|url| beamspeak_protocol::connection_address(url).context("invalid --public-url"))
            .collect::<Result<_>>()?,
        ice_servers: args.ice_servers,
        gateway: (layout.is_some() || !gateway.neighbors.is_empty()).then_some(gateway),
        trusted_gateways: (!trusted_gateways.is_empty()).then_some(trusted_gateways),
        objects: layout.as_ref().map(tower_objects).unwrap_or_default(),
        owners: args.owners.iter().copied().collect(),
        refused_words,
        on_change,
        store,
        rules: Permissions {
            files: args.files,
            sharing: args.sharing,
            ..Default::default()
        },
        files: args.files_dir,
        ring: None,
    };
    let server = Server::bind(args.addr, config).await?;
    let addr = server.local_addr()?;
    println!("server: ws://{addr}");
    for entrance in server.voice_entrances() {
        println!("voice: {entrance}");
    }
    if let Some(entrance) = server.video_entrance() {
        println!("sharing: {entrance}");
    }
    if let Some(entrance) = server.gateway_entrance() {
        println!("voice to other servers: {entrance}");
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
    server.run().await;
    Ok(())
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

fn read(path: &Path) -> Result<String> {
    std::fs::read_to_string(path).with_context(|| path.display().to_string())
}

fn tower_objects(layout: &Layout) -> Vec<Object> {
    let object = |name: &str, value, owners_only| Object {
        scope: CHANNEL.into(),
        name: name.into(),
        value,
        // A lift does not remember where it was.
        lasts: owners_only,
        owners_only,
        // The other clients list the servers.
        everywhere: owners_only,
    };
    vec![
        object(LAYOUT, layout.to_json(), true),
        object(LIFT, Lift::default().to_json(), false),
    ]
}

/// Lets clients reach the servers in the tower, and also `neighbors`.
fn lead_to(neighbors: Vec<String>) -> OnChange {
    Arc::new(move |name, value| {
        if name != LAYOUT {
            return Ok(None);
        }
        let urls = Layout::parse(value)?.urls();
        Ok(Some(neighbors.iter().cloned().chain(urls).collect()))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tls_proxy_keeps_the_public_scheme_on_any_port() {
        let args =
            Args::try_parse_from(["server", "--public-url", "wss://voice.example:8443"]).unwrap();
        assert_eq!(args.public_urls, ["wss://voice.example:8443"]);
        assert!(args.addr.ip().is_loopback());
        assert!(parse_listener("[::1]:8080").is_ok());
        assert!(parse_listener("0.0.0.0:8080").is_err());
        assert!(parse_accounts("https://id.example/").is_ok());
        assert!(parse_accounts("http://id.example").is_err());
        for flag in ["--public-url", "--trust-gateway", "--gateway-to"] {
            assert!(Args::try_parse_from(["server", flag, "ws://remote"]).is_err());
        }
    }
}
