//! Programs that ask to act for someone, and where they may be sent back to.
//!
//! A client is either a document on the web at the URL that is its id, or it
//! registered here. Then its id is what it said about itself, signed, so that
//! strangers cannot fill the store.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD as BASE64;
use beamspeak_pass::{Issuer, open};
use beamspeak_protocol::clean_alias;
use serde::{Deserialize, Serialize};
use tokio::sync::Semaphore;
use ureq::config::Config;
use ureq::http::Uri;
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};
use webauthn_rs::prelude::Url;

const PURPOSE: &str = "client";
const MAX_REDIRECTS: usize = 10;
/// Ids are part of URLs.
const MAX_REGISTRATION: usize = 1500;
const MAX_DOCUMENT: u64 = 16 * 1024;
const MAX_KNOWN: usize = 1000;
const FETCH_TIMEOUT: Duration = Duration::from_secs(5);
const FETCHES: usize = 8;
const LONGEST: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Client {
    #[serde(default, rename = "client_name")]
    pub name: String,
    pub redirect_uris: Vec<String>,
}

impl Client {
    fn check(mut self) -> Result<Self> {
        self.name = clean_alias(&self.name);
        let count = self.redirect_uris.len();
        ensure!(
            (1..=MAX_REDIRECTS).contains(&count),
            "redirect_uris must have 1 to {MAX_REDIRECTS} entries"
        );
        for uri in &self.redirect_uris {
            let url = Url::parse(uri).with_context(|| format!("{uri} is no URL"))?;
            ensure!(
                url.scheme() == "https" && url.host_str().is_some() || is_local(&url),
                "{uri} is neither https nor on localhost"
            );
            ensure!(
                url.fragment().is_none() && url.username().is_empty() && url.password().is_none(),
                "{uri} has parts that do not belong there"
            );
        }
        Ok(self)
    }

    /// Programs on the user's machine use whatever port is free.
    pub fn may_return_to(&self, uri: &str) -> bool {
        self.redirect_uris.iter().any(|known| {
            if known == uri {
                return true;
            }
            let (Ok(mut known), Ok(mut url)) = (Url::parse(known), Url::parse(uri)) else {
                return false;
            };
            is_local(&known)
                && is_local(&url)
                && known.set_port(None).is_ok()
                && url.set_port(None).is_ok()
                && known == url
        })
    }
}

/// Whether this is a program on the user's own machine.
pub fn is_local(url: &Url) -> bool {
    let host = url.host_str().unwrap_or_default();
    url.scheme() == "http" && ["localhost", "127.0.0.1", "[::1]"].contains(&host)
}

/// The id of a client that registers itself.
pub fn register(issuer: &Issuer, client: Client) -> Result<(String, Client)> {
    let client = client.check()?;
    let data = serde_json::to_vec(&client)?;
    ensure!(data.len() <= MAX_REGISTRATION, "that is too much");
    Ok((BASE64.encode(issuer.seal(PURPOSE, &data)), client))
}

/// Gets a document from the web, and how long it stays good.
pub type Fetch = Arc<dyn Fn(&str) -> Result<(Vec<u8>, Duration)> + Send + Sync>;

pub struct Clients {
    fetch: Fetch,
    fetches: Semaphore,
    known: Mutex<HashMap<String, (Instant, Client)>>,
}

impl Clients {
    pub fn new(fetch: Fetch) -> Self {
        Self {
            fetch,
            fetches: Semaphore::new(FETCHES),
            known: Mutex::default(),
        }
    }

    pub async fn find(&self, issuer: &Issuer, id: &str) -> Result<Client> {
        if !id.starts_with("https://") {
            let sealed = BASE64.decode(id).ok();
            let keys = [issuer.public_key()];
            let data = sealed.as_deref().and_then(|it| open(PURPOSE, it, &keys));
            let data = data.context("this app is not registered here")?;
            return Ok(serde_json::from_slice(data)?);
        }
        if let Some((until, client)) = self.known.lock().unwrap().get(id)
            && *until > Instant::now()
        {
            return Ok(client.clone());
        }
        let url = Url::parse(id).context("the app's id is no URL")?;
        // The same URL written in another way would be another client.
        ensure!(
            url.as_str() == id
                && url.path() != "/"
                && url.fragment().is_none()
                && url.username().is_empty()
                && url.password().is_none(),
            "the app's id is not a proper URL"
        );
        let _permit = self.fetches.try_acquire().context("too much going on")?;
        let (fetch, address) = (Arc::clone(&self.fetch), id.to_string());
        let fetched = tokio::task::spawn_blocking(move || fetch(&address)).await?;
        let (document, lifetime) = fetched.with_context(|| format!("cannot get {id}"))?;
        let client = read(id, &document)?;
        let now = Instant::now();
        let mut known = self.known.lock().unwrap();
        known.retain(|_, (until, _)| *until > now);
        if known.len() < MAX_KNOWN && !lifetime.is_zero() {
            let until = now + lifetime.min(LONGEST);
            known.insert(id.into(), (until, client.clone()));
        }
        Ok(client)
    }
}

fn read(id: &str, document: &[u8]) -> Result<Client> {
    #[derive(Deserialize)]
    struct Document {
        client_id: String,
        #[serde(default)]
        token_endpoint_auth_method: Option<String>,
        #[serde(flatten)]
        client: Client,
    }
    let document: Document =
        serde_json::from_slice(document).context("the app's document is unreadable")?;
    ensure!(
        document.client_id == id,
        "the app's document is about another app"
    );
    let method = document.token_endpoint_auth_method;
    ensure!(
        method.is_none_or(|it| it == "none"),
        "the app wants to prove itself in a way that is not supported"
    );
    let client = document.client.check()?;
    ensure!(!client.name.is_empty(), "the app has no name");
    Ok(client)
}

/// Finds only addresses that anyone could reach, as strangers choose what to
/// ask for. What is found is also what gets connected.
#[derive(Debug)]
struct Public(DefaultResolver);

impl Resolver for Public {
    fn resolve(
        &self,
        uri: &Uri,
        config: &Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let mut public = self.empty();
        for addr in self.0.resolve(uri, config, timeout)?.iter() {
            if is_public(addr) {
                public.push(*addr);
            }
        }
        match public.is_empty() {
            true => Err(ureq::Error::HostNotFound),
            false => Ok(public),
        }
    }
}

fn is_public(addr: &SocketAddr) -> bool {
    match addr.ip() {
        IpAddr::V4(ip) => is_public_v4(ip),
        // Only what is handed out to sites, and not the ranges in it that lead
        // to IPv4 addresses or are for examples.
        IpAddr::V6(ip) => {
            let [a, b, ..] = ip.segments();
            a & 0xe000 == 0x2000 && a != 0x2002 && !(a == 0x2001 && (b < 0x200 || b == 0xdb8))
        }
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    let special = match a {
        0 | 10 | 127 | 224.. => true,
        100 => b & 0xc0 == 64,
        169 => b == 254,
        172 => b & 0xf0 == 16,
        192 => b == 168 || b == 0 || (b, c) == (88, 99),
        198 => b & 0xfe == 18 || (b, c) == (51, 100),
        203 => (b, c) == (0, 113),
        _ => false,
    };
    !special
}

pub fn fetch(url: &str) -> Result<(Vec<u8>, Duration)> {
    let config = Config::builder()
        .https_only(true)
        .max_redirects(0)
        .proxy(None)
        .timeout_global(Some(FETCH_TIMEOUT))
        .user_agent("BeamSpeak accounts")
        .build();
    let resolver = Public(DefaultResolver::default());
    let agent = ureq::Agent::with_parts(config, DefaultConnector::default(), resolver);
    let request = agent.get(url).header("accept", "application/json");
    let mut response = request.call()?;
    ensure!(response.status() == 200, "status {}", response.status());
    let caching = response.headers().get("cache-control");
    let lifetime = lifetime(caching.and_then(|it| it.to_str().ok()).unwrap_or_default());
    let document = response.body_mut().with_config().limit(MAX_DOCUMENT);
    Ok((document.read_to_vec()?, lifetime))
}

fn lifetime(caching: &str) -> Duration {
    let mut parts = caching.split(',').map(str::trim);
    if parts.clone().any(|it| it == "no-store" || it == "no-cache") {
        return Duration::ZERO;
    }
    let age = parts.find_map(|it| it.strip_prefix("max-age=")?.parse().ok());
    Duration::from_secs(age.unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client(uris: &[&str]) -> Client {
        Client {
            name: "App".into(),
            redirect_uris: uris.iter().map(|it| it.to_string()).collect(),
        }
    }

    #[test]
    fn apps_are_sent_back_only_where_they_said() {
        let app = client(&["https://app.example/back", "http://localhost/back"]);
        let app = app.check().unwrap();
        assert!(app.may_return_to("https://app.example/back"));
        assert!(app.may_return_to("http://localhost:4567/back"));
        for elsewhere in [
            "https://app.example/back/",
            "https://app.example:444/back",
            "https://app.example/back?x=1",
            "http://app.example/back",
            "http://127.0.0.1:4567/back",
            "http://localhost:4567/other",
            "http://localhost.evil.example/back",
            "http://user@localhost/back",
        ] {
            assert!(!app.may_return_to(elsewhere), "{elsewhere}");
        }
        for bad in [
            "http://app.example/",
            "app://back",
            "javascript:alert(1)",
            "https://app.example/#a",
            "nonsense",
        ] {
            assert!(client(&[bad]).check().is_err(), "{bad}");
        }
        assert!(client(&[]).check().is_err());
    }

    #[test]
    fn documents_must_be_about_their_own_url() {
        let id = "https://app.example/client.json";
        let document = |id: &str, method: &str| {
            serde_json::to_vec(&serde_json::json!({
                "client_id": id,
                "client_name": "App",
                "redirect_uris": ["http://localhost/back"],
                "token_endpoint_auth_method": method,
            }))
            .unwrap()
        };
        assert!(read(id, &document(id, "none")).is_ok());
        assert!(read(id, &document("https://other.example/", "none")).is_err());
        assert!(read(id, &document(id, "private_key_jwt")).is_err());
        assert!(read(id, b"<html>").is_err());
    }

    #[test]
    fn nothing_private_is_fetched() {
        for (ip, public) in [
            ("1.1.1.1", true),
            ("2606:4700::1111", true),
            ("127.0.0.1", false),
            ("10.1.2.3", false),
            ("100.64.0.1", false),
            ("169.254.169.254", false),
            ("172.31.0.1", false),
            ("192.168.1.1", false),
            ("0.0.0.0", false),
            ("::1", false),
            ("::ffff:127.0.0.1", false),
            ("64:ff9b::7f00:1", false),
            ("2002:7f00:1::", false),
            ("fd00::1", false),
            ("fe80::1", false),
        ] {
            let addr = SocketAddr::new(ip.parse().unwrap(), 443);
            assert_eq!(is_public(&addr), public, "{ip}");
        }
        assert!(fetch("https://localhost/client.json").is_err());
        assert!(fetch("https://127.0.0.1/client.json").is_err());
        assert!(fetch("http://example.com/client.json").is_err());
    }

    #[test]
    fn documents_stay_good_as_long_as_they_say() {
        assert_eq!(lifetime("public, max-age=60"), Duration::from_secs(60));
        assert_eq!(lifetime("max-age=60, no-store"), Duration::ZERO);
        assert_eq!(lifetime(""), Duration::ZERO);
    }
}
