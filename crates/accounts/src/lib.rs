//! Accounts for the users of several servers.
//!
//! An account belongs to whoever has one of its passkeys. With it they link
//! the keys of their devices, on this service's page. Linked devices get passes,
//! which servers accept without asking this service.

mod clients;
mod contacts;
mod expiring;
mod import;
mod keys;
mod oauth;
#[cfg(feature = "review")]
pub mod review;
mod store;

use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, anyhow, ensure};
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderName, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use beamspeak_pass::Issuer;
use beamspeak_protocol::{self as pb, clean_alias, is_name};
use qrcode::{QrCode, render::svg};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use webauthn_rs::prelude::*;

use clients::Clients;
pub use clients::{Fetch, fetch};
use expiring::Expiring;
pub use store::{Account, Store, hex, parse_hex};

/// How long a device that was signed out can stay on a server at most.
const PASS_LIFETIME: Duration = Duration::from_secs(15 * 60);
/// After this long, nobody can use a deleted account on any server.
const DELETION_DELAY: Duration = Duration::from_secs(16 * 60);
const CEREMONY_LIFETIME: Duration = Duration::from_secs(5 * 60);
const SESSION_LIFETIME: Duration = Duration::from_secs(10 * 60);
const CODE_LIFETIME: Duration = Duration::from_secs(2 * 60);
/// Enough to pick up one's phone.
const ADDITION_LIFETIME: Duration = Duration::from_secs(15 * 60);
const MAX_BODY: usize = 64 * 1024;

pub struct Config {
    /// Where browsers find this service.
    pub url: String,
    /// The domain that passkeys belong to, for good: that of `url`, or one
    /// that contains it.
    pub domain: String,
    /// The servers that passes are for.
    pub servers: Vec<String>,
    pub issuer: Issuer,
    /// How to get what apps say about themselves: with [`fetch`].
    pub fetch: Fetch,
}

/// What the account of someone without a name is called.
const NAMELESS: &str = "BeamSpeak";
const ES256: i64 = -7;

struct Service {
    store: Store,
    url: String,
    issuer: Issuer,
    servers: Vec<String>,
    /// Where the pages of those servers are.
    origins: Vec<String>,
    webauthn: Webauthn,
    registrations: Mutex<Expiring<Registration>>,
    logins: Mutex<Expiring<DiscoverableAuthentication>>,
    /// Accounts of people who just used their passkey.
    sessions: Mutex<Expiring<[u8; 32]>>,
    /// Devices to link, and to which account.
    codes: Mutex<Expiring<([u8; 32], Link)>>,
    /// Where agents find those servers.
    resources: Vec<String>,
    clients: Clients,
    requests: Mutex<Expiring<oauth::Request>>,
    grants: Mutex<Expiring<oauth::Grant>>,
    seen: Mutex<contacts::Seen>,
}

struct Registration {
    state: PasskeyRegistration,
    account: [u8; 32],
    is_new: bool,
    recovery: Option<String>,
}

#[derive(Clone)]
struct Link {
    account: [u8; 32],
    device: String,
}

fn service(config: Config, store: Store) -> Result<Service> {
    pb::account_address(&config.url).context("invalid or insecure account URL")?;
    for server in &config.servers {
        pb::connection_address(server).context("invalid or insecure server URL")?;
    }
    let url = Url::parse(&config.url).context("the service's URL")?;
    let webauthn = WebauthnBuilder::new(&config.domain, &url)
        .context("the domain must contain the service's URL")?
        .rp_name("BeamSpeak")
        .build()?;
    let origin = |server: &String| Some(format!("https://{}", server.strip_prefix("wss://")?));
    let resource = |server: &String| Some(format!("http{}/mcp", server.strip_prefix("ws")?));
    Ok(Service {
        resources: config.servers.iter().filter_map(resource).collect(),
        clients: Clients::new(config.fetch),
        requests: Mutex::new(Expiring::new(oauth::REQUEST_LIFETIME)),
        grants: Mutex::new(Expiring::new(CODE_LIFETIME)),
        store,
        url: config.url,
        issuer: config.issuer,
        origins: config.servers.iter().filter_map(origin).collect(),
        servers: config.servers,
        webauthn,
        registrations: Mutex::new(Expiring::new(CEREMONY_LIFETIME)),
        logins: Mutex::new(Expiring::new(CEREMONY_LIFETIME)),
        sessions: Mutex::new(Expiring::new(SESSION_LIFETIME)),
        codes: Mutex::new(Expiring::new(CODE_LIFETIME)),
        seen: Default::default(),
    })
}

pub fn app(config: Config, store: Store) -> Result<Router> {
    let service = service(config, store)?;
    let file = |kind: &'static str, content: &'static str| {
        get(move || async move { ([(header::CONTENT_TYPE, kind)], content) })
    };
    let router = Router::new()
        .route(
            "/",
            file(
                "text/html; charset=utf-8",
                include_str!("../page/index.html"),
            ),
        )
        .route(
            "/page.js",
            file("text/javascript", include_str!("../page/page.js")),
        )
        .route(
            "/page.css",
            file("text/css", include_str!("../page/page.css")),
        )
        .route(
            "/wordmark.svg",
            file("image/svg+xml", include_str!("../page/wordmark.svg")),
        )
        .route("/api/register", post(register))
        .route("/api/register/finish", post(finish_registration))
        .route("/api/login", post(login))
        .route("/api/login/finish", post(finish_login))
        .route("/api/name", post(name))
        .route("/api/account", post(account))
        .route("/api/delete", post(delete))
        .route("/api/deleted", get(deleted))
        .route("/api/devices/add", post(add_device))
        .route("/api/passkeys/remove", post(remove_passkey))
        .route("/api/devices/remove", post(remove_device))
        .route("/api/approve", post(approve))
        .route("/api/pass", post(pass))
        .route("/api/keys", post(keys::request))
        .route("/api/contacts", post(contacts::request))
        .route("/api/contacts/visit", post(contacts::visit))
        .route("/api/contacts/link", post(contacts::link))
        .merge(oauth::routes())
        .layer(DefaultBodyLimit::max(MAX_BODY))
        .layer(axum::middleware::map_response(protect))
        .with_state(Arc::new(service));
    Ok(router)
}

/// The page runs only its own script, and nobody can put it into a frame to
/// trick users into clicking there.
async fn protect(mut response: Response) -> Response {
    let policy = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; connect-src 'self'; \
                  form-action 'none'; base-uri 'none'; frame-ancestors 'none'";
    for (name, value) in [
        (header::CONTENT_SECURITY_POLICY, policy),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::CACHE_CONTROL, "no-store"),
    ] {
        response
            .headers_mut()
            .insert(name, value.parse().expect("a valid header"));
    }
    response
}

type Shared = State<Arc<Service>>;
type Answer = Result<Json<Value>, Failure>;

struct Failure(StatusCode, String);

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

/// Trouble of our own, which is nobody else's business.
impl From<anyhow::Error> for Failure {
    fn from(err: anyhow::Error) -> Self {
        eprintln!("{err:#}");
        Self(
            StatusCode::INTERNAL_SERVER_ERROR,
            "something went wrong here".into(),
        )
    }
}

impl From<WebauthnError> for Failure {
    fn from(err: WebauthnError) -> Self {
        bad(&format!("that passkey did not work: {err}"))
    }
}

fn bad(why: &str) -> Failure {
    Failure(StatusCode::BAD_REQUEST, why.into())
}

fn random() -> Result<[u8; 32]> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes)?;
    Ok(bytes)
}

/// What leads to the phone apps.
const APP_SCHEME: &str = "io.beamspeak";

impl Service {
    /// The account of whoever holds this session.
    async fn account(&self, session: &str) -> Result<Account, Failure> {
        let account = self.sessions.lock().unwrap().get(session);
        let account = match account {
            Some(id) => self.store.account(&id).await?,
            None => None,
        };
        account.ok_or_else(|| Failure(StatusCode::UNAUTHORIZED, "sign in again".into()))
    }

    async fn open_session(&self, id: [u8; 32]) -> Answer {
        let account = self.store.account(&id).await?;
        let named = account.is_some_and(|it| it.named);
        let session = self.sessions.lock().unwrap().insert(id)?;
        Ok(Json(json!({ "session": session, "named": named })))
    }

    /// Whether a code may go to this address: a program on the user's own
    /// machine, the app on their phone, or the page of a server. So nobody can
    /// link their own device by having someone else open a link.
    fn may_return_to(&self, url: &Url) -> bool {
        let local = url.scheme() == "http" && url.host_str() == Some("127.0.0.1");
        let origin = url.origin().ascii_serialization();
        let ours = self.origins.contains(&origin);
        let app = url.scheme() == APP_SCHEME;
        (local || app || ours) && url.username().is_empty() && url.password().is_none()
    }
}

#[derive(Deserialize)]
struct Register {
    /// To add a passkey to one's account.
    session: Option<String>,
    /// To add a passkey to an account without any that works.
    recovery: Option<String>,
}

async fn register(State(service): Shared, Json(request): Json<Register>) -> Answer {
    let known = match (&request.session, &request.recovery) {
        (Some(session), _) => Some(service.account(session).await?),
        (None, Some(code)) => {
            let account = service.store.recovery(code, SystemTime::now()).await?;
            Some(account.ok_or_else(|| bad("this link has expired or was already used"))?)
        }
        (None, None) => None,
    };
    let (id, name, passkeys) = match &known {
        Some(account) => {
            let name = account.name.as_str();
            let passkeys = service.store.passkeys(&account.id).await?;
            let passkeys = passkeys.iter().map(|it| it.passkey.cred_id().clone());
            (account.id, name, passkeys.collect())
        }
        // The page puts in the name that the user chose.
        None => (random()?, NAMELESS, Vec::new()),
    };
    let handle = store::handle(&id);
    let webauthn = &service.webauthn;
    let (options, state) =
        webauthn.start_passkey_registration(handle, name, name, Some(passkeys))?;
    let mut options = serde_json::to_value(options).context("options")?;
    plain(&mut options);
    // So that signing in needs no user name.
    let selection = &mut options["publicKey"]["authenticatorSelection"];
    selection["residentKey"] = "required".into();
    selection["requireResidentKey"] = true.into();
    // The best supported one first, as some devices look no further.
    if let Some(kinds) = options["publicKey"]["pubKeyCredParams"].as_array_mut() {
        kinds.sort_by_key(|kind| kind["alg"] != ES256);
    }
    let registration = Registration {
        state,
        account: id,
        is_new: known.is_none(),
        recovery: request.recovery.filter(|_| request.session.is_none()),
    };
    let ceremony = service.registrations.lock().unwrap().insert(registration)?;
    Ok(Json(
        json!({ "ceremony": ceremony, "options": options["publicKey"] }),
    ))
}

/// Leaves out extensions. Nothing here depends on them, and not every password
/// manager knows them.
fn plain(options: &mut Value) {
    if let Some(options) = options["publicKey"].as_object_mut() {
        options.remove("extensions");
    }
}

#[derive(Deserialize)]
struct Finish<T> {
    ceremony: String,
    /// For a new account.
    #[serde(default)]
    name: String,
    credential: T,
}

fn late() -> Failure {
    bad("that took too long, so please try again")
}

async fn finish_registration(
    State(service): Shared,
    Json(request): Json<Finish<RegisterPublicKeyCredential>>,
) -> Answer {
    let registration = service
        .registrations
        .lock()
        .unwrap()
        .take(&request.ceremony);
    let registration = registration.ok_or_else(late)?;
    let webauthn = &service.webauthn;
    let passkey = webauthn.finish_passkey_registration(&request.credential, &registration.state)?;
    if let Some(code) = &registration.recovery
        && !service
            .store
            .spend_recovery(&registration.account, code)
            .await?
    {
        return Err(bad("this link was already used"));
    }
    if registration.is_new {
        let id = &registration.account;
        service.store.add_account(id, NAMELESS, &passkey).await?;
        // Whoever was just too late with the name chooses another.
        service.store.rename(id, &request.name).await?;
    } else {
        service
            .store
            .add_passkey(&registration.account, &passkey)
            .await?;
    }
    service.open_session(registration.account).await
}

async fn login(State(service): Shared) -> Answer {
    let (options, state) = service.webauthn.start_discoverable_authentication()?;
    let mut options = serde_json::to_value(options).context("options")?;
    plain(&mut options);
    let ceremony = service.logins.lock().unwrap().insert(state)?;
    Ok(Json(
        json!({ "ceremony": ceremony, "options": options["publicKey"] }),
    ))
}

async fn finish_login(
    State(service): Shared,
    Json(request): Json<Finish<PublicKeyCredential>>,
) -> Answer {
    let state = service.logins.lock().unwrap().take(&request.ceremony);
    let state = state.ok_or_else(late)?;
    let webauthn = &service.webauthn;
    let (handle, passkey) = webauthn.identify_discoverable_authentication(&request.credential)?;
    let known = service.store.passkey(passkey).await?;
    let known = known.filter(|(account, _)| store::handle(account) == handle);
    let (account, mut passkey) =
        known.ok_or_else(|| bad("this passkey was removed from its account"))?;
    let result =
        webauthn.finish_discoverable_authentication_v2(&request.credential, state, &passkey)?;
    if passkey.update_credential(&result) == Some(true) {
        service.store.update_passkey(&account, &passkey).await?;
    }
    service.open_session(account).await
}

#[derive(Deserialize)]
struct Name {
    /// Only asks whether the name is free if missing.
    session: Option<String>,
    name: String,
}

async fn name(State(service): Shared, Json(request): Json<Name>) -> Answer {
    if !is_name(&request.name) {
        return Err(bad(
            "a name has 2 to 32 letters, digits, - and _, and starts and ends with a letter or digit",
        ));
    }
    let Some(session) = &request.session else {
        let free = service.store.is_free(&request.name).await?;
        return Ok(Json(json!({ "free": free })));
    };
    let account = service.account(session).await?;
    if !service.store.rename(&account.id, &request.name).await? {
        return Err(bad(&format!("the name {} is taken", request.name)));
    }
    Ok(Json(json!({})))
}

#[derive(Deserialize)]
struct Session {
    session: String,
}

#[derive(Serialize)]
struct Item {
    id: String,
    name: String,
    /// Unix time in seconds.
    added: i64,
}

async fn account(State(service): Shared, Json(request): Json<Session>) -> Answer {
    let account = service.account(&request.session).await?;
    let passkeys = service.store.passkeys(&account.id).await?.into_iter();
    let passkeys = passkeys.map(|it| Item {
        id: hex(it.passkey.cred_id().as_ref()),
        name: "Passkey".into(),
        added: it.added,
    });
    let devices = service.store.devices(&account.id).await?.into_iter();
    let devices = devices.map(|it| Item {
        id: hex(&it.key),
        name: it.name,
        added: it.added,
    });
    let agents = service.store.agents(&account.id).await?.into_iter();
    let agents = agents.map(|it| Item {
        name: format!(
            "@{}/{} on {}",
            account.name,
            it.name,
            oauth::host(&it.resource)
        ),
        id: it.id,
        added: it.added,
    });
    Ok(Json(json!({
        "agents": agents.collect::<Vec<_>>(),
        "id": hex(&account.id),
        "name": account.name,
        "passkeys": passkeys.collect::<Vec<_>>(),
        "devices": devices.collect::<Vec<_>>(),
        "servers": service.origins,
    })))
}

#[derive(Deserialize)]
struct Delete {
    session: String,
    /// Typed once more, so that nobody does this by mistake.
    name: String,
}

async fn delete(State(service): Shared, Json(request): Json<Delete>) -> Answer {
    let account = service.account(&request.session).await?;
    if !request.name.eq_ignore_ascii_case(&account.name) {
        return Err(bad("that is not the name of your account"));
    }
    service.store.delete_account(&account.id).await?;
    Ok(Json(json!({})))
}

/// Tells servers whose messages they have to erase. The ids say nothing to
/// anyone who does not know them already.
async fn deleted(State(service): Shared) -> Answer {
    let end = SystemTime::now() - DELETION_DELAY;
    let accounts = service.store.deleted(end).await?;
    Ok(Json(json!({ "accounts": accounts })))
}

/// A link for making a passkey on another device, also as a picture for its
/// camera.
async fn add_device(State(service): Shared, Json(request): Json<Session>) -> Answer {
    let account = service.account(&request.session).await?;
    let expires = SystemTime::now() + ADDITION_LIFETIME;
    let code = service.store.add_recovery(&account.id, expires).await?;
    let link = format!("{}/#recover={code}", service.url);
    let picture = QrCode::new(&link).map_err(|err| anyhow!("cannot draw the link: {err}"))?;
    let picture = picture.render::<svg::Color>().build();
    Ok(Json(json!({ "link": link, "picture": picture })))
}

#[derive(Deserialize)]
struct Remove {
    session: String,
    id: String,
}

async fn remove_passkey(State(service): Shared, Json(request): Json<Remove>) -> Answer {
    let account = service.account(&request.session).await?;
    let id = parse_hex(&request.id).ok_or_else(|| bad("that is not a passkey"))?;
    if !service.store.remove_passkey(&account.id, &id).await? {
        return Err(bad("you would have no way to sign in without it"));
    }
    Ok(Json(json!({})))
}

async fn remove_device(State(service): Shared, Json(request): Json<Remove>) -> Answer {
    let account = service.account(&request.session).await?;
    let key = parse_hex(&request.id).ok_or_else(|| bad("that is not a device"))?;
    service.store.remove_device(&account.id, &key).await?;
    Ok(Json(json!({})))
}

fn parse_key(text: &str) -> Result<[u8; 32], Failure> {
    let key = parse_hex(text).and_then(|key| key.try_into().ok());
    key.ok_or_else(|| bad("that is not the key of a device"))
}

#[derive(Deserialize)]
struct Approve {
    session: String,
    key: String,
    device: String,
    #[serde(rename = "return")]
    back: String,
}

async fn approve(State(service): Shared, Json(request): Json<Approve>) -> Answer {
    let account = service.account(&request.session).await?.id;
    let key = parse_key(&request.key)?;
    let back = Url::parse(&request.back).ok();
    let back = back.filter(|url| service.may_return_to(url));
    let back = back.ok_or_else(|| bad("BeamSpeak did not ask for this"))?;
    let device = match clean_alias(&request.device) {
        device if device.is_empty() => "Device".into(),
        device => device,
    };
    let link = Link { account, device };
    let code = service.codes.lock().unwrap().insert((key, link))?;
    Ok(Json(json!({ "go": format!("{back}{code}") })))
}

#[derive(Deserialize)]
struct PassRequest {
    key: String,
    /// Links the device first.
    code: Option<String>,
}

/// Anyone may ask, because a pass is useless without its device's key. The
/// request is plain text so that browsers send it from any page at once.
async fn pass(State(service): Shared, body: Bytes) -> Response {
    cors(issue(&service, &body).await)
}

fn cors(answer: Answer) -> Response {
    let headers: [(HeaderName, _); 1] = [(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")];
    (headers, answer).into_response()
}

async fn issue(service: &Service, body: &[u8]) -> Answer {
    let request: PassRequest = serde_json::from_slice(body).map_err(|err| bad(&err.to_string()))?;
    let key = parse_key(&request.key)?;
    if let Some(code) = &request.code {
        let link = service.codes.lock().unwrap().take(code);
        let link = link.filter(|(intended, _)| *intended == key);
        let (_, link) = link.ok_or_else(|| bad("this sign-in has expired, so please try again"))?;
        service
            .store
            .link_device(&link.account, &key, &link.device)
            .await?;
    }
    let Some((account, prekeys)) = service.store.linked_device(&key).await? else {
        return Err(Failure(
            StatusCode::NOT_FOUND,
            "this device is signed out".into(),
        ));
    };
    if account.blocked {
        return Err(Failure(
            StatusCode::FORBIDDEN,
            "this account is blocked".into(),
        ));
    }
    service.seen.lock().unwrap().note(account.id);
    let servers: Vec<&str> = service.servers.iter().map(String::as_str).collect();
    let expires = SystemTime::now() + PASS_LIFETIME;
    let unique = if account.named { &*account.name } else { "" };
    let holder = Some((account.id, unique));
    let pass = service.issuer.issue(key, holder, &servers, expires);
    // Peers only need to see the address of the server they are on.
    let proofs: Vec<_> = servers
        .iter()
        .map(|server| hex(&service.issuer.issue(key, holder, &[*server], expires)))
        .collect();
    let name = Some(account.name).filter(|name| name != NAMELESS);
    let name = name.unwrap_or_default();
    let issuer = hex(service.issuer.public_key().as_bytes());
    Ok(Json(
        json!({ "pass": hex(&pass), "name": name, "issuer": issuer, "prekeys": prekeys, "proofs": proofs }),
    ))
}

/// Reads the issuer's secret, 64 hexadecimal digits, creating it if missing.
pub fn load_issuer(path: &std::path::Path) -> Result<Issuer> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    if !path.exists() {
        let mut options = std::fs::OpenOptions::new();
        let mut file = options
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?;
        writeln!(file, "{}", hex(&random()?))?;
    }
    let seed = parse_hex(std::fs::read_to_string(path)?.trim()).unwrap_or_default();
    ensure!(seed.len() == 32, "expected 64 hex digits");
    Ok(Issuer::from_seed(seed.try_into().expect("32 bytes")))
}
