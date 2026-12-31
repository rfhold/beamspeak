//! Feeds the client and carries out what it asks for.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};
use std::time::Duration;

use beamspeak_core::{
    Call, Client, Guest, Identity, Object, Output, State, Status, TICK, Talk, hex, parse_server,
};
use beamspeak_voice::proximity::Hearing;
use gloo_timers::callback::Interval;
use gloo_timers::future::sleep;
use tokio::sync::{mpsc, watch};
use wasm_bindgen_futures::spawn_local;
use web_sys::{AudioContext, AudioContextState};

use crate::link::{Link, LinkEvent};
use crate::microphone::{self, Microphone};
use crate::shares::{Capture, Pictures, ShareEvent, ShareLink};
use crate::sign_in::{self, SignIn};
use crate::socket::{Socket, SocketEvent};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Servers send something more often than this.
const IDLE_TIMEOUT: Duration = Duration::from_secs(15);

pub struct Config {
    /// The server, or an invite link to it.
    pub url: String,
    pub identity: Identity,
    /// From [`crate::returned`].
    pub sign_in: Option<SignIn>,
    /// What others should call the user. May be empty.
    pub alias: String,
    /// Whether to use voice on servers without a relay, where others in voice
    /// can see the user's IP address.
    pub direct_voice: bool,
    /// Present for proximity voice.
    pub hearing: Option<Hearing>,
}

/// A running client. Dropping it disconnects.
pub struct Engine {
    /// See [`Client::state`].
    pub state: watch::Receiver<State>,
    /// See [`Client::voice`].
    pub voice: watch::Receiver<State>,
    /// See [`Client::phone`].
    pub phone: watch::Receiver<Option<State>>,
    /// See [`Client::call`].
    pub call: watch::Receiver<Option<State>>,
    pub chat: mpsc::UnboundedReceiver<Talk>,
    /// People on the servers being visited.
    pub guests: watch::Receiver<Vec<Guest>>,
    /// See [`Client::access`].
    pub access: watch::Receiver<BTreeMap<String, Status>>,
    /// What the server or the channel shares, whenever it changes.
    pub objects: mpsc::UnboundedReceiver<Object>,
    /// Names and ids of the microphones, once one has been used.
    pub microphones: watch::Receiver<Vec<(String, String)>>,
    /// What the user watches and shares.
    pub pictures: watch::Receiver<Pictures>,
    driver: Handle,
    _tick: Interval,
}

impl Engine {
    /// Fails if the address is not usable.
    pub fn start(config: Config) -> Result<Self, String> {
        let (url, invite) = parse_server(&config.url);
        let key = hex(&config.identity.public_key());
        let mut client = Client::new(config.identity.clone(), &url, config.hearing);
        client.allow_direct_voice(config.direct_voice);
        client.set_alias(&config.alias);
        let invited = invite.is_some();
        client.set_invite(invite.unwrap_or_default());
        let (state_sender, state) = watch::channel(client.state().clone());
        let (voice_sender, voice) = watch::channel(client.voice().clone());
        let (phone_sender, phone) = watch::channel(None);
        let (call_sender, call) = watch::channel(None);
        let (chat_sender, chat) = mpsc::unbounded_channel();
        let (guests_sender, guests) = watch::channel(Vec::new());
        let (access_sender, access) = watch::channel(BTreeMap::new());
        let (objects_sender, objects) = mpsc::unbounded_channel();
        let (microphones_sender, microphones) = watch::channel(Vec::new());
        let (pictures_sender, pictures) = watch::channel(Pictures::default());
        let driver = Handle(Rc::new(RefCell::new(Driver {
            url,
            key,
            identity: config.identity,
            sign_in: config.sign_in,
            invited,
            client,
            spatial: config.hearing.is_some(),
            state: state_sender,
            voice: voice_sender,
            phone: phone_sender,
            call: call_sender,
            chat: chat_sender,
            guests: guests_sender,
            access: access_sender,
            objects: objects_sender,
            microphones: microphones_sender,
            pictures: pictures_sender,
            socket: None,
            stopped: false,
            connection: 0,
            heard: 0.0,
            opened: false,
            links: BTreeMap::new(),
            share_link: None,
            captures: BTreeMap::new(),
            context: None,
            device: String::new(),
            microphone: None,
            wanted: None,
            request: 0,
        })));
        driver.dial()?;
        let tick = driver.clone();
        let mut last = js_sys::Date::now();
        let tick = Interval::new(TICK.as_millis() as u32, move || {
            let now = js_sys::Date::now();
            let elapsed = Duration::from_millis((now - last) as u64);
            last = now;
            tick.update(|driver| driver.tick(elapsed));
            tick.check_connection();
        });
        Ok(Self {
            state,
            voice,
            phone,
            call,
            chat,
            guests,
            access,
            objects,
            microphones,
            pictures,
            driver,
            _tick: tick,
        })
    }

    /// Applies what the user wants. Joining voice for the first time must be
    /// in response to a click or key, or browsers play no sound.
    pub fn update(&self, change: impl FnOnce(&mut Client)) {
        self.driver.update(|driver| change(&mut driver.client));
    }

    pub fn remote(&self) -> Remote {
        Remote(Rc::downgrade(&self.driver.0))
    }

    /// Has the user sign in, if [`Status::SignIn`] asks for that. This leaves
    /// the page; see [`crate::returned`].
    pub fn sign_in(&self) {
        let driver = self.driver.0.borrow();
        let state = driver.client.state();
        if let Status::SignIn(accounts) = &state.status {
            sign_in::leave(accounts, &driver.key, &state.alias, driver.invited);
        }
    }

    /// Uses the microphone with this id. Empty for the default one.
    pub fn choose_microphone(&self, id: String) {
        self.driver.update(|driver| driver.device = id);
    }

    pub(crate) fn default_microphone(&self) -> bool {
        self.driver.0.borrow().device.is_empty()
    }

    /// Stop capture and disconnect even if navigating away stalls.
    pub fn shutdown(&self) -> bool {
        let mut driver = self.driver.0.borrow_mut();
        if driver.stopped {
            return false;
        }
        crate::captions::abort();
        driver.client.set_voice(false);
        driver.stopped = true;
        // Whatever is still under way belongs to the past.
        driver.connection += 1;
        driver.request += 1;
        driver.socket = None;
        driver.links.clear();
        driver.share_link = None;
        driver.captures.clear();
        driver.microphone = None;
        driver.close_context();
        true
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct Driver {
    url: String,
    /// The user's public key, in hexadecimal.
    key: String,
    identity: Identity,
    sign_in: Option<SignIn>,
    invited: bool,
    client: Client,
    /// Whether voices come from a direction.
    spatial: bool,
    state: watch::Sender<State>,
    voice: watch::Sender<State>,
    phone: watch::Sender<Option<State>>,
    call: watch::Sender<Option<State>>,
    chat: mpsc::UnboundedSender<Talk>,
    guests: watch::Sender<Vec<Guest>>,
    access: watch::Sender<BTreeMap<String, Status>>,
    objects: mpsc::UnboundedSender<Object>,
    microphones: watch::Sender<Vec<(String, String)>>,
    pictures: watch::Sender<Pictures>,
    socket: Option<Socket>,
    stopped: bool,
    /// Counts connections, so that news from an earlier one can be ignored.
    connection: u64,
    /// When it last showed that it works, in milliseconds.
    heard: f64,
    opened: bool,
    links: BTreeMap<u64, Link>,
    /// The connection for what people share, and its number.
    share_link: Option<(u64, ShareLink)>,
    /// What the user shares, by place.
    captures: BTreeMap<usize, Capture>,
    /// Analyses voices to tell who is talking. Present while in voice.
    context: Option<AudioContext>,
    device: String,
    microphone: Option<Microphone>,
    /// The device that should be open now, if any.
    wanted: Option<String>,
    /// Counts microphone requests, so that an outdated one can be ignored.
    request: u64,
}

/// Changes the client for as long as its [`Engine`] exists.
#[derive(Clone)]
pub struct Remote(Weak<RefCell<Driver>>);

impl Remote {
    /// See [`Engine::update`].
    pub fn update(&self, change: impl FnOnce(&mut Client)) {
        if let Some(driver) = self.0.upgrade() {
            Handle(driver).update(|driver| change(&mut driver.client));
        }
    }

    /// Shows this to people wherever the user is in voice, until they or the
    /// client end that.
    pub fn share(&self, capture: Capture) {
        let Some(driver) = self.0.upgrade() else {
            return;
        };
        let remote = self.clone();
        Handle(driver).update(|driver| {
            let sound = capture.has_sound();
            let Some(place) = driver.client.share(capture.kind, sound) else {
                return;
            };
            capture.on_ended(move || remote.update(|client| client.stop_share(place)));
            if let Some((_, link)) = &driver.share_link {
                link.send(place, Some(&capture));
            }
            driver.captures.insert(place, capture);
        });
    }
}

#[derive(Clone)]
struct Handle(Rc<RefCell<Driver>>);

impl Handle {
    /// Changes something, then deals with the consequences.
    fn update(&self, change: impl FnOnce(&mut Driver)) {
        if self.0.borrow().stopped {
            return;
        }
        change(&mut self.0.borrow_mut());
        self.flush();
    }

    fn flush(&self) {
        let mut driver = self.0.borrow_mut();
        self.follow_voice(&mut driver);
        let default_device = driver.device.is_empty();
        crate::captions::follow(&mut driver.client, default_device);
        while let Some(output) = driver.client.poll() {
            match output {
                Output::Send(message) => {
                    if let Some(socket) = &driver.socket {
                        socket.send(&message);
                    }
                }
                Output::Open {
                    link,
                    call: Call::Shares,
                } => self.open_shares(&mut driver, link),
                Output::Open { link, call } => self.open_link(&mut driver, link, call),
                Output::Video {
                    link,
                    place,
                    number,
                    key,
                } => {
                    if let Some((id, active)) = &driver.share_link
                        && *id == link
                        && active.install(place, number, key.as_bytes()).is_err()
                    {
                        driver.client.link_failed(link);
                    }
                }
                Output::Media {
                    link,
                    sender,
                    voice_id,
                    key,
                } => {
                    if let Some(active) = driver.links.get(&link)
                        && active.install(sender, voice_id, key.as_bytes()).is_err()
                    {
                        driver.client.link_failed(link);
                    }
                }
                Output::Answer { link, sdp } => {
                    if let Some((id, shares)) = &driver.share_link
                        && *id == link
                    {
                        shares.answer(&sdp);
                    } else if let Some(link) = driver.links.get(&link) {
                        link.answer(sdp);
                    }
                }
                Output::Close { link } => {
                    driver.links.remove(&link);
                    driver.share_link.take_if(|(id, _)| *id == link);
                }
                Output::Chat(chat) => drop(driver.chat.send(Talk::Chat(chat))),
                Output::Erase(erase) => drop(driver.chat.send(Talk::Erase(erase))),
                Output::Alert(alert) => drop(driver.chat.send(Talk::Alert(alert))),
                Output::Calm(tag) => drop(driver.chat.send(Talk::Calm(tag))),
                Output::File(loaded) => drop(driver.chat.send(Talk::File(loaded))),
                Output::Object(object) => drop(driver.objects.send(object)),
                Output::GetPass(accounts) => self.get_pass(&mut driver, accounts),
                Output::Keys {
                    accounts,
                    id,
                    request,
                } => {
                    let handle = self.clone();
                    spawn_local(async move {
                        let keys = sign_in::ask(&accounts, "keys", &request).await.ok();
                        handle.update(|driver| driver.client.got_keys(id, keys));
                    });
                }
                Output::Contacts {
                    accounts,
                    id,
                    request,
                } => {
                    let handle = self.clone();
                    spawn_local(async move {
                        let answer = sign_in::ask(&accounts, "contacts", &request).await;
                        handle.update(|driver| driver.client.got_contacts(id, answer));
                    });
                }
                Output::Reconnect => {
                    driver.socket = None;
                    driver.connection += 1;
                    driver.client.closed("accepting the invite");
                    self.redial(driver.connection, Duration::ZERO);
                }
            }
        }
        driver.follow_shares();
        driver.publish();
    }

    fn get_pass(&self, driver: &mut Driver, accounts: String) {
        let sign_in = driver.sign_in.take_if(|it| it.accounts == accounts);
        let (key, handle) = (driver.key.clone(), self.clone());
        let identity = driver.identity.clone();
        spawn_local(async move {
            let code = sign_in.as_ref().map(|it| it.code.as_str());
            let pass = async {
                use beamspeak_core::PassProblem::Failed;
                let grant = sign_in::get_pass(&accounts, &key, code).await?;
                if let Some(request) = identity.refill(&grant).map_err(Failed)? {
                    let answer = sign_in::ask(&accounts, "keys", &request).await;
                    let answer = answer.map_err(Failed)?;
                    identity.refilled(&request, &answer).map_err(Failed)?;
                }
                Ok(grant)
            }
            .await;
            handle.update(|driver| driver.client.got_pass(&accounts, pass));
            // A denial can arrive while the redial timer is already running.
            let connection = handle.0.borrow().connection;
            if handle.0.borrow().client.should_disconnect() {
                handle.socket_event(connection, SocketEvent::Closed);
            }
        });
    }

    fn dial(&self) -> Result<(), String> {
        let mut driver = self.0.borrow_mut();
        driver.connection += 1;
        let connection = driver.connection;
        let handle = self.clone();
        let report = move |event| handle.socket_event(connection, event);
        driver.socket = Some(Socket::open(&driver.url, report)?);
        driver.heard = js_sys::Date::now();
        driver.opened = false;
        Ok(())
    }

    /// Browsers can take minutes to notice that a server is gone.
    fn check_connection(&self) {
        let driver = self.0.borrow();
        let limit = if driver.opened {
            IDLE_TIMEOUT
        } else {
            CONNECT_TIMEOUT
        };
        let quiet = js_sys::Date::now() - driver.heard;
        let connection = driver.connection;
        let is_dead = driver.socket.is_some()
            && (driver.client.should_disconnect() || quiet > limit.as_millis() as f64);
        drop(driver);
        if is_dead {
            self.socket_event(connection, SocketEvent::Closed);
        }
    }

    fn socket_event(&self, connection: u64, event: SocketEvent) {
        if self.0.borrow().connection != connection {
            return;
        }
        self.0.borrow_mut().heard = js_sys::Date::now();
        match event {
            SocketEvent::Opened => self.update(|driver| {
                driver.opened = true;
                driver.client.opened();
            }),
            SocketEvent::Received(message) => {
                self.update(|driver| driver.client.received(&message));
            }
            SocketEvent::Closed => {
                let mut retry = None;
                self.update(|driver| {
                    driver.connection += 1;
                    driver.socket = None;
                    retry = driver.client.closed("connection lost");
                });
                if let Some(delay) = retry {
                    self.redial(self.0.borrow().connection, delay);
                }
            }
        }
    }

    fn redial(&self, connection: u64, delay: Duration) {
        let handle = self.clone();
        spawn_local(async move {
            sleep(delay).await;
            // The user may have gone elsewhere in the meantime.
            if handle.0.borrow().connection != connection {
                return;
            }
            if handle.dial().is_err() {
                let connection = handle.0.borrow().connection;
                handle.socket_event(connection, SocketEvent::Closed);
            }
        });
    }

    fn open_link(&self, driver: &mut Driver, id: u64, call: Call) {
        let handle = self.clone();
        let report = move |event| {
            handle.update(|driver| match event {
                LinkEvent::Described(sdp) => driver.client.link_described(id, sdp),
                LinkEvent::Connected => driver.client.link_connected(id),
                LinkEvent::Failed => driver.client.link_failed(id),
            });
        };
        let ice_servers = driver.client.ice_servers(&call);
        let context = driver.context.as_ref();
        match Link::open(id, call, ice_servers, context, driver.spatial, report) {
            Ok(link) => {
                driver.links.insert(id, link);
                driver.connect_microphone();
            }
            Err(_) => driver.client.link_failed(id),
        }
    }

    fn open_shares(&self, driver: &mut Driver, id: u64) {
        let handle = self.clone();
        let report = move |event| {
            handle.update(|driver| match event {
                ShareEvent::Link(LinkEvent::Described(sdp)) => {
                    driver.client.link_described(id, sdp);
                }
                ShareEvent::Link(LinkEvent::Connected) => driver.client.link_connected(id),
                ShareEvent::Link(LinkEvent::Failed) => driver.client.link_failed(id),
                // Whatever arrives is looked at after every change.
                ShareEvent::Changed => {}
            });
        };
        match ShareLink::open(report) {
            Ok(link) => {
                for (place, capture) in &driver.captures {
                    link.send(*place, Some(capture));
                }
                driver.share_link = Some((id, link));
            }
            Err(_) => driver.client.link_failed(id),
        }
    }

    /// Has sound and the microphone open only while they are needed.
    fn follow_voice(&self, driver: &mut Driver) {
        let in_voice = driver.client.is_talking();
        let muted = driver.client.voice().muted;
        if !in_voice {
            driver.close_context();
        } else if driver.context.is_none() {
            driver.context = AudioContext::new().ok();
        }
        let wanted = (in_voice && !muted).then(|| driver.device.clone());
        if in_voice && muted {
            driver.client.set_audio("muted".into());
        }
        if driver.wanted == wanted {
            return;
        }
        driver.wanted.clone_from(&wanted);
        driver.microphone = None;
        driver.request += 1;
        driver.connect_microphone();
        let Some(device) = wanted else {
            return;
        };
        driver.client.set_audio("opening microphone".into());
        let (request, context) = (driver.request, driver.context.clone());
        let handle = self.clone();
        spawn_local(async move {
            let opened = Microphone::open(&device, context.as_ref()).await;
            let names = microphone::list().await;
            handle.update(|driver| {
                if driver.request != request {
                    return;
                }
                if let Ok(names) = names {
                    driver.microphones.send_replace(names);
                }
                let status = match opened {
                    Ok(microphone) => {
                        driver.microphone = Some(microphone);
                        driver.connect_microphone();
                        "microphone live".into()
                    }
                    Err(err) => format!("listening only: {err}"),
                };
                driver.client.set_audio(status);
            });
        });
    }
}

impl Driver {
    fn tick(&mut self, elapsed: Duration) {
        if let Some(context) = &self.context
            && context.state() == AudioContextState::Suspended
        {
            // Allowed as soon as the user has clicked anything.
            drop(context.resume());
        }
        let microphone = self.microphone.as_mut();
        let me = microphone.is_some_and(Microphone::is_speaking);
        let voices = self.links.values().flat_map(Link::speaking);
        self.client.set_speaking(me, &voices.collect());
        self.client.tick_elapsed(elapsed);
        let gains = self.client.gains().into_iter().collect();
        for link in self.links.values() {
            link.set_gains(&gains);
        }
        self.connect_microphone();
    }

    /// Stops capturing what is not shared any more, and shows what arrives.
    fn follow_shares(&mut self) {
        let places: Vec<_> = self.client.voice().sharing().map(|it| it.place).collect();
        while let Some(place) = self
            .captures
            .keys()
            .copied()
            .find(|it| !places.contains(&Some(*it)))
        {
            self.captures.remove(&place);
            if let Some((_, link)) = &self.share_link {
                link.send(place, None);
            }
        }
        let own = self.captures.iter();
        // `it.stream.clone()` would be the browser's own, which captures once
        // more and goes on when this one is stopped.
        let own = own.map(|(place, it)| (*place, Clone::clone(&it.stream)));
        let others = self.share_link.as_ref().map(|(_, it)| it.arriving());
        let pictures = Pictures {
            others: others.unwrap_or_default(),
            own: own.collect(),
        };
        self.pictures.send_if_modified(|shown| {
            let changed = *shown != pictures;
            if changed {
                *shown = pictures;
            }
            changed
        });
    }

    fn publish(&self) {
        fn share<T: PartialEq + Clone>(sender: &watch::Sender<T>, value: &T) {
            sender.send_if_modified(|published| {
                let changed = published != value;
                if changed {
                    published.clone_from(value);
                }
                changed
            });
        }
        share(&self.access, &self.client.access());
        share(&self.guests, &self.client.guests());
        share(&self.state, self.client.state());
        share(&self.phone, &self.client.phone().cloned());
        share(&self.call, &self.client.call().cloned());
        share(&self.voice, self.client.voice());
    }

    /// Sends the microphone, or nothing if it is closed, over every link with
    /// someone at the other end who should hear it.
    fn connect_microphone(&self) {
        let track = self.microphone.as_ref().and_then(Microphone::track);
        let listeners = self.client.listeners();
        for (id, link) in &self.links {
            link.send_track(track.as_ref().filter(|_| listeners.contains(id)));
        }
    }

    fn close_context(&mut self) {
        if let Some(context) = self.context.take() {
            drop(context.close());
        }
    }
}
