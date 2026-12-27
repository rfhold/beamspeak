//! The app without its views.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use beamspeak_core::{
    Client, Entry, Identity, Object, State, Status, Talk, hex, parse_hex, parse_server, put_first,
};
use beamspeak_native::{Config, Engine, Profile, Recognizer};
use beamspeak_tower::{CHANNEL, LAYOUT, Layout};
use beamspeak_voice::vad::VoiceGate;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::Problem;
use crate::log::{Line, Log};
use crate::screen::{Place, Room, Screen, Site};
use crate::sound::{PhoneAudio, Sound};
use crate::speech::{PhoneRecognizer, Speech};

/// Where users begin on a server that says nothing about its channels.
const LOBBY: &str = "lobby";
/// Where the account service sends users after signing in.
const SIGNED_IN: &str = "io.beamspeak:/signed-in?code=";

#[uniffi::export(with_foreign)]
pub trait Listener: Send + Sync {
    /// There is something new to draw. Called often, and on other threads.
    fn changed(&self);
}

/// The whole client. Every method returns at once.
#[derive(uniffi::Object)]
pub struct Phone {
    orders: UnboundedSender<Order>,
    shared: Arc<Mutex<Shared>>,
}

/// What the views may ask for at any time.
#[derive(Default)]
struct Shared {
    screen: Screen,
    logs: HashMap<(String, String), Log>,
    state: Option<State>,
    /// The state of the place in view, which may be a private conversation.
    view: Option<State>,
    /// The user's public key, in hexadecimal.
    key: String,
    /// Whether the user came with an invite.
    invited: bool,
}

enum Order {
    Connect {
        server: String,
        alias: String,
    },
    Disconnect,
    SignedIn(String),
    /// Whether captions are on, for later engines too.
    Captions(bool),
    Update(Box<dyn FnOnce(&mut Client) + Send>),
}

#[uniffi::export]
impl Phone {
    /// The OS supplies the signing and history keys.
    #[uniffi::constructor]
    pub fn new(
        directory: String,
        seed: Vec<u8>,
        sound: Arc<dyn Sound>,
        speech: Option<Arc<dyn Speech>>,
        listener: Arc<dyn Listener>,
    ) -> Result<Arc<Self>, Problem> {
        let mut seed = seed;
        let identity = Identity::from_device(&seed);
        seed.fill(0);
        let identity = identity.ok_or_else(|| anyhow::anyhow!("invalid device key length"))?;
        std::fs::create_dir_all(&directory).map_err(anyhow::Error::from)?;
        let profile = Profile::new(PathBuf::from(directory).join("identity.key"));
        let identity = profile.remember_keys(identity);
        let shared = Arc::new(Mutex::new(Shared {
            key: hex(&identity.public_key()),
            ..Default::default()
        }));
        let (orders, inbox) = unbounded_channel();
        let worker = Worker {
            identity,
            sound,
            speech,
            listener,
            shared: Arc::clone(&shared),
            engine: None,
            arriving: None,
            captions: false,
            home: String::new(),
            problem: None,
            layout: Layout::default(),
            seen: BTreeMap::new(),
            unread: BTreeSet::new(),
            log_version: 0,
            recent: profile.servers(),
            alias: profile.alias(),
            profile,
        };
        worker.draw();
        let runtime = tokio::runtime::Builder::new_current_thread().build();
        let runtime = runtime.map_err(anyhow::Error::from)?;
        std::thread::Builder::new()
            .name("beamspeak-app".into())
            .spawn(move || runtime.block_on(worker.run(inbox)))
            .map_err(anyhow::Error::from)?;
        Ok(Arc::new(Self { orders, shared }))
    }

    /// Everything to draw, apart from the messages.
    pub fn screen(&self) -> Screen {
        self.shared.lock().unwrap().screen.clone()
    }

    /// The messages in the place in view.
    pub fn log(&self) -> Vec<Line> {
        let shared = self.shared.lock().unwrap();
        let place = &shared.screen.place;
        let key = (place.server.clone(), place.channel.clone());
        match (shared.logs.get(&key), &shared.view) {
            (Some(log), Some(view)) => log.lines(view),
            _ => Vec::new(),
        }
    }

    /// Goes to a server, or through an invite link, as `alias`.
    pub fn connect(&self, server: String, alias: String) {
        self.order(Order::Connect { server, alias });
    }

    pub fn disconnect(&self) {
        self.order(Order::Disconnect);
    }

    /// The page where the user signs in, to open in the browser. It ends at an
    /// address that begins with `io.beamspeak:`, for [`Self::signed_in`].
    pub fn sign_in_link(&self, device: String) -> Option<String> {
        let shared = self.shared.lock().unwrap();
        match &shared.state.as_ref()?.status {
            Status::SignIn(accounts) => Some(beamspeak_core::sign_in_link(
                accounts,
                &shared.key,
                SIGNED_IN,
                &device,
                &shared.screen.alias,
                shared.invited,
            )),
            _ => None,
        }
    }

    /// Takes the address to which that page led. Returns whether it was one.
    pub fn signed_in(&self, address: String) -> bool {
        let code = address.strip_prefix(SIGNED_IN);
        if let Some(code) = code {
            self.order(Order::SignedIn(code.into()));
        }
        code.is_some()
    }

    pub fn use_invite(&self, link: String) {
        self.update(move |client| client.use_invite(&link));
    }

    /// Looks at a channel of the server at `url`.
    pub fn show(&self, url: String, channel: String) {
        let elsewhere = {
            let shared = self.shared.lock().unwrap();
            shared.state.as_ref().is_none_or(|it| it.server != url)
        };
        self.update(move |client| {
            client.close_direct();
            if elsewhere {
                client.show(&url, &channel);
            }
            client.join(&channel);
        });
    }

    /// Looks at a private conversation.
    pub fn show_direct(&self, scope: String) {
        self.update(move |client| client.show_direct(&scope));
    }

    /// Looks at the one with these people, such as `@ann, @bob`.
    pub fn write_to(&self, people: String) {
        let names = people.split([' ', ',']);
        let names = names.map(|it| it.trim_start_matches('@').to_string());
        let people: Vec<_> = names.filter(|it| !it.is_empty()).collect();
        self.update(move |client| {
            // The channel is where it says if there is no such person.
            client.close_direct();
            client.open_direct(&people);
        });
    }

    /// Says this in `place`, if that is still in view. Returns whether it is.
    pub fn say(&self, place: Place, text: String) -> bool {
        let now = self.shared.lock().unwrap().screen.place.clone();
        if (&now.server, &now.channel) != (&place.server, &place.channel) {
            return false;
        }
        self.update(move |client| {
            if place.is_private {
                if client.phone().is_some_and(|it| it.channel == place.channel) {
                    client.say_direct(&text);
                }
            } else if client.state().channel == place.channel {
                client.say(&text);
            }
        });
        true
    }

    /// Deletes a message in `place` for everyone. See [`Line::may_erase`].
    pub fn erase(&self, place: Place, number: u64) {
        self.update(move |client| client.erase(&place.channel, number));
    }

    /// Tells the server's owners about someone in `place`, and about a message
    /// of theirs if there is a `number` or `text`. The answer is a notice.
    pub fn report(&self, place: Place, user: String, number: u64, text: String, reason: String) {
        if let Some(user) = parse_user(&user) {
            self.update(move |client| {
                client.report(&place.channel, user, number, &text, &reason);
            });
        }
    }

    /// Hides someone and their agents everywhere, or no longer.
    pub fn block(&self, user: String, handle: String, blocked: bool) {
        if let Some(user) = parse_user(&user) {
            self.update(move |client| client.block(user, &handle, blocked));
        }
    }

    pub fn load_earlier(&self) {
        let is_full = {
            let shared = self.shared.lock().unwrap();
            let place = &shared.screen.place;
            let key = (place.server.clone(), place.channel.clone());
            shared.logs.get(&key).is_some_and(Log::is_full)
        };
        if is_full {
            return;
        }
        self.update(|client| match client.phone() {
            Some(_) => client.load_earlier_direct(),
            None => client.load_earlier(),
        });
    }

    /// Joins voice in the place in view.
    pub fn join_voice(&self) {
        self.update(|client| match client.phone() {
            Some(_) => client.set_call(true),
            None => client.set_voice(true),
        });
    }

    /// Leaves voice, wherever that is.
    pub fn leave_voice(&self) {
        self.update(|client| {
            if client.call().is_some() {
                client.set_call(false);
            } else {
                client.set_voice(false);
            }
        });
    }

    pub fn set_muted(&self, muted: bool) {
        self.update(move |client| client.set_muted(muted));
    }

    /// Whether to show people what the user says as text.
    pub fn set_captions(&self, on: bool) {
        self.order(Order::Captions(on));
    }

    /// Asks for a link that lets so many people in.
    pub fn create_invite(&self, people: u32) {
        self.update(move |client| client.create_invite(people));
    }

    pub fn dismiss_invite(&self) {
        self.update(|client| client.dismiss_invite());
    }

    /// Handles of whom the user may mean who has typed this much of a mention.
    pub fn suggest(&self, typed: String) -> Vec<String> {
        let shared = self.shared.lock().unwrap();
        let found = shared.state.as_ref().map(|it| it.suggest(&typed));
        let found = found.unwrap_or_default().into_iter();
        found.map(|it| it.handle).collect()
    }
}

impl Phone {
    fn order(&self, order: Order) {
        let _ = self.orders.send(order);
    }

    fn update(&self, change: impl FnOnce(&mut Client) + Send + 'static) {
        self.order(Order::Update(Box::new(change)));
    }
}

/// Runs the engine, on a thread of its own.
struct Worker {
    identity: Identity,
    profile: Profile,
    sound: Arc<dyn Sound>,
    speech: Option<Arc<dyn Speech>>,
    listener: Arc<dyn Listener>,
    shared: Arc<Mutex<Shared>>,
    engine: Option<Engine>,
    /// The URL of the server that the user chose.
    home: String,
    /// The server to remember once the user gets in.
    arriving: Option<String>,
    /// Why there is no engine, if there should be one.
    problem: Option<String>,
    recent: Vec<String>,
    alias: String,
    captions: bool,
    layout: Layout,
    /// Channels that the layout does not have, by server.
    seen: BTreeMap<String, Vec<String>>,
    /// Servers with messages that the user has not looked at.
    unread: BTreeSet<String>,
    log_version: u64,
}

enum News {
    State,
    Talk(Talk),
    Object(Object),
}

impl Worker {
    async fn run(mut self, mut inbox: UnboundedReceiver<Order>) {
        loop {
            tokio::select! {
                order = inbox.recv() => match order {
                    Some(order) => self.obey(order),
                    None => return,
                },
                news = news(&mut self.engine) => self.learn(news),
            }
            self.draw();
        }
    }

    fn obey(&mut self, order: Order) {
        match order {
            Order::Connect { server, alias } => self.connect(&server, &alias),
            Order::Disconnect => self.leave(),
            Order::SignedIn(code) => {
                if let Some(engine) = &self.engine {
                    engine.signed_in(code);
                }
            }
            Order::Captions(on) => {
                self.captions = on;
                self.update(move |client| client.set_captions(on));
            }
            Order::Update(change) => self.update(change),
        }
    }

    fn update(&self, change: impl FnOnce(&mut Client) + Send + 'static) {
        if let Some(engine) = &self.engine {
            engine.update(change);
        }
    }

    fn leave(&mut self) {
        // Lets go of the sound devices before they are opened again.
        self.engine = None;
        self.arriving = None;
        self.problem = None;
        self.layout = Layout::default();
        self.seen.clear();
        self.unread.clear();
        let mut shared = self.shared.lock().unwrap();
        shared.logs.clear();
        shared.state = None;
        shared.view = None;
    }

    fn connect(&mut self, server: &str, alias: &str) {
        self.leave();
        let (url, invite) = parse_server(server);
        self.shared.lock().unwrap().invited = invite.is_some();
        self.home.clone_from(&url);
        self.arriving = Some(url);
        // Forgetting it is no reason to stay out.
        let _ = self.profile.save_alias(alias);
        self.alias = self.profile.alias();
        let recognizer = self.speech.clone().map(PhoneRecognizer);
        let engine = Engine::start(Config {
            url: server.into(),
            identity: self.identity.clone(),
            alias: self.alias.clone(),
            pass: None,
            audio: Box::new(PhoneAudio(Arc::clone(&self.sound))),
            recognizer: recognizer.map(|it| Box::new(it) as Box<dyn Recognizer>),
            captions: self.captions,
            gate_db: VoiceGate::DEFAULT_DB,
            // Others could see the phone's IP address.
            direct_voice: false,
            hearing: None,
        });
        match engine {
            Ok(engine) => {
                engine.update(|client| client.join(LOBBY));
                self.engine = Some(engine);
            }
            Err(err) => self.problem = Some(format!("{err:#}")),
        }
    }

    fn learn(&mut self, news: News) {
        match news {
            News::State => self.look(),
            News::Object(object) => {
                if (&*object.scope, &*object.name) == (CHANNEL, LAYOUT)
                    && let Ok(layout) = Layout::parse(&object.value)
                {
                    let urls = layout.urls();
                    self.layout = layout;
                    self.update(move |client| client.keep_open(&urls));
                }
            }
            News::Talk(Talk::Erase(erase)) => {
                let mut shared = self.shared.lock().unwrap();
                let mut changed = false;
                for ((server, channel), log) in &mut shared.logs {
                    changed |= log.erase(&erase, server, channel);
                }
                self.log_version += u64::from(changed);
            }
            News::Talk(Talk::Chat(chat)) => {
                let mut shared = self.shared.lock().unwrap();
                let shown = shared.state.as_ref().map(|it| &it.server);
                if !chat.earlier
                    && matches!(chat.entry, Entry::Message { .. })
                    && shown.is_some_and(|shown| *shown != chat.server)
                {
                    self.unread.insert(chat.server.clone());
                }
                let log = shared.logs.entry((chat.server, chat.channel)).or_default();
                log.add(chat.entry, chat.earlier);
                self.log_version += 1;
            }
        }
    }

    /// Takes note of where the user is now.
    fn look(&mut self) {
        let Some(engine) = &self.engine else {
            return;
        };
        let state = engine.state.borrow().clone();
        self.unread.remove(&state.server);
        if state.is_online() && self.arriving.take_if(|it| *it == state.server).is_some() {
            put_first(&mut self.recent, &state.server);
            let _ = self.profile.save_server(&state.server);
        }
        let sites = self.layout.list(&self.home);
        let site = sites.iter().find(|it| it.url == state.server);
        let seen = self.seen.entry(state.server.clone()).or_default();
        for channel in state.mentioned.iter().chain([&state.channel]) {
            let listed = site.is_some_and(|it| it.channels().any(|it| it == channel));
            if !channel.is_empty() && !listed && !seen.contains(channel) {
                seen.push(channel.clone());
            }
        }
    }

    fn draw(&self) {
        let mut screen = Screen {
            home: self.home.clone(),
            recent: self.recent.clone(),
            alias: self.alias.clone(),
            trouble: self.problem.clone(),
            log_version: self.log_version,
            ..Default::default()
        };
        let mut shared = self.shared.lock().unwrap();
        if let Some(engine) = &self.engine {
            let state = engine.state.borrow().clone();
            let voice = engine.voice.borrow();
            let phone = engine.phone.borrow().clone();
            screen.show(&state, phone.as_ref(), &voice);
            screen.sites = self.sites(&state, &voice);
            shared.view = phone.or_else(|| Some(state.clone()));
            shared.state = Some(state);
        }
        if screen != shared.screen {
            shared.screen = screen;
            drop(shared);
            self.listener.changed();
        }
    }

    fn sites(&self, state: &State, voice: &State) -> Vec<Site> {
        let site = |site: beamspeak_tower::Site| {
            let shown = site.url == state.server;
            let seen = self.seen.get(&site.url).into_iter().flatten();
            let rooms = site.channels().chain(seen).map(|name| Room {
                name: name.clone(),
                shown: shown && *name == state.channel,
                mentioned: shown && state.mentioned.contains(name),
                talking: voice.in_voice && (&voice.server, &voice.channel) == (&site.url, name),
            });
            Site {
                shown,
                unread: self.unread.contains(&site.url),
                rooms: rooms.collect(),
                name: site.name,
                url: site.url,
            }
        };
        self.layout.list(&self.home).into_iter().map(site).collect()
    }
}

fn parse_user(user: &str) -> Option<[u8; 32]> {
    parse_hex(user)?.try_into().ok()
}

/// Waits for the engine to have something to say.
async fn news(engine: &mut Option<Engine>) -> News {
    let Some(engine) = engine else {
        return std::future::pending().await;
    };
    tokio::select! {
        Some(chat) = engine.chat.recv() => News::Talk(chat),
        Some(object) = engine.objects.recv() => News::Object(object),
        Ok(()) = engine.state.changed() => News::State,
        Ok(()) = engine.voice.changed() => News::State,
        Ok(()) = engine.phone.changed() => News::State,
        else => std::future::pending().await,
    }
}
