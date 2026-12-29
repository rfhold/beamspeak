//! The app without its views.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use beamspeak_core::{
    Channel, Client, ContactAction, Entry, Erase, Identity, Object, State, Status, Talk, hex,
    is_direct, parse_contact, parse_hex, parse_server, put_first,
};
use beamspeak_native::{Capture, Config, Engine, Pictures, Profile, Recognizer};
use beamspeak_tower::{CHANNEL, LAYOUT, Layout};
use beamspeak_voice::vad::VoiceGate;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::watch;

use crate::Problem;
use crate::files::{FileState, NewFile};
use crate::log::{Line, Log};
use crate::screen::{Book, Place, Room, Screen, Site};
use crate::shares::{ShareFilm, ShareId, ShareSource, Still};
use crate::sound::{PhoneAudio, Sound};
use crate::speech::{PhoneRecognizer, Speech};

/// Where the account service sends users after signing in.
const SIGNED_IN: &str = "io.beamspeak:/signed-in?code=";

#[uniffi::export(with_foreign)]
pub trait Listener: Send + Sync {
    /// There is something new to draw. Called often, and on other threads.
    fn changed(&self);
    /// There is something to notify the user of, as they look elsewhere.
    fn alert(&self, notice: Notice);
    /// The one with this tag is of no interest any more.
    fn calm(&self, tag: String);
    /// How it goes with something from [`Phone::load_file`].
    fn file(&self, id: String, state: FileState);
    /// There are new ones for [`Phone::picture`]. Called up to 30 times a
    /// second for each share.
    fn pictures(&self);
}

/// Never says what someone wrote.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Notice {
    /// Takes the place of an earlier one with the same.
    pub tag: String,
    /// Where it leads, for [`Phone::open`].
    pub server: String,
    pub scope: String,
    pub title: String,
    /// May be empty.
    pub body: String,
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
    pictures: Option<watch::Receiver<Pictures>>,
}

impl Shared {
    /// Of the place in view.
    fn log(&self) -> Option<&Log> {
        let place = &self.screen.place;
        let key = (place.server.clone(), place.channel.clone());
        self.logs.get(&key)
    }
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
    /// Whether to look at the first page rather than at the channel.
    Home(bool),
    /// Whether the user looks at the app, for later engines too.
    Attentive(bool),
    DeclineInvite,
    Share(Capture),
    Update(Box<dyn FnOnce(&mut Client) + Send>),
}

/// What the user can do about their contacts. Others are named by
/// [`crate::Face::user`].
#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum ContactAct {
    /// Asks them, or accepts what they asked.
    Ask {
        user: String,
    },
    Decline {
        user: String,
    },
    /// Also takes back a request.
    Remove {
        user: String,
    },
    /// Asks whoever is in [`crate::Book::invited`].
    AskInvited,
    Dismiss,
    /// Makes a new link, or ends the last one.
    Link {
        on: bool,
    },
    ShareStatus {
        on: bool,
    },
}

impl ContactAct {
    fn read(self) -> Option<ContactAction> {
        Some(match self {
            Self::Ask { user } => ContactAction::Ask(parse_user(&user)?),
            Self::Decline { user } => ContactAction::Decline(parse_user(&user)?),
            Self::Remove { user } => ContactAction::Remove(parse_user(&user)?),
            Self::AskInvited => ContactAction::AskInvited,
            Self::Dismiss => ContactAction::Dismiss,
            Self::Link { on } => ContactAction::Link(on),
            Self::ShareStatus { on } => ContactAction::ShareStatus(on),
        })
    }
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
            at_home: false,
            attentive: true,
            alerts: BTreeSet::new(),
            problem: None,
            layout: Layout::default(),
            channels: BTreeMap::new(),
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
        match (shared.log(), &shared.view) {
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

    /// Takes an invite, or a link of someone who can be a contact.
    pub fn open_link(&self, link: String) {
        self.update(move |client| match parse_contact(&link) {
            Some(_) => client.contact(ContactAction::Look(link)),
            None => client.use_invite(&link),
        });
    }

    /// Enters the channel in [`Screen::preview`].
    pub fn accept_invite(&self) {
        self.order(Order::Home(false));
        self.update(Client::accept_invite);
    }

    pub fn decline_invite(&self) {
        self.order(Order::DeclineInvite);
    }

    pub fn contact(&self, act: ContactAct) {
        if let Some(action) = act.read() {
            self.update(move |client| client.contact(action));
        }
    }

    /// Whether members of the server in view can find the user by name.
    pub fn set_discoverable(&self, on: bool) {
        self.update(move |client| client.set_discoverable(on));
    }

    /// Finds members who allow that. Nothing ends it.
    pub fn search_people(&self, text: String) {
        self.update(move |client| client.search_people(text.trim()));
    }

    /// Looks at the first page. The channel stays open.
    pub fn show_home(&self) {
        self.update(Client::close_direct);
        self.order(Order::Home(true));
    }

    /// Leaves the channel in view, and stays on the server.
    pub fn close_channel(&self) {
        self.update(|client| client.join(""));
    }

    /// Gives up the user's own access to a channel.
    pub fn give_up(&self, channel: String) {
        self.update(move |client| client.revoke(&channel, None));
    }

    /// Looks at a channel of the server at `url`.
    pub fn show(&self, url: String, channel: String) {
        let elsewhere = {
            let shared = self.shared.lock().unwrap();
            shared.state.as_ref().is_none_or(|it| it.server != url)
        };
        self.order(Order::Home(false));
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

    /// Goes to where a [`Notice`] or a [`crate::Ringing`] leads.
    pub fn open(&self, server: String, scope: String) {
        if scope.is_empty() {
            return self.show_home();
        }
        if !is_direct(&scope) {
            return self.show(server, scope);
        }
        self.update(move |client| {
            if client.state().server != server {
                client.show(&server, "");
            }
            client.show_direct(&scope);
        });
    }

    /// Joins a call that rings. See [`Screen::ringing`].
    pub fn answer(&self, server: String, scope: String) {
        self.update(move |client| client.answer(&server, &scope));
    }

    pub fn decline(&self, server: String, scope: String) {
        self.update(move |client| client.decline(&server, &scope));
    }

    /// Whether to do without notifications of the place in view.
    pub fn silence(&self, on: bool) {
        let scope = self.shared.lock().unwrap().screen.place.channel.clone();
        self.update(move |client| client.silence(&scope, on));
    }

    /// Whether the user looks at the app. While they do not, messages do not
    /// count as read, and the listener gets notices.
    pub fn set_attentive(&self, on: bool) {
        self.order(Order::Attentive(on));
    }

    /// Looks at the one with these people, such as `@ann, @bob`.
    pub fn write_to(&self, people: String) {
        let names = people.split([' ', ',']);
        let names = names.map(|it| it.trim_start_matches('@').to_string());
        let people: Vec<_> = names.filter(|it| !it.is_empty()).collect();
        self.update(move |client| client.open_direct(&people));
    }

    /// As [`Self::write_to`], to one of the user's contacts.
    pub fn write_to_contact(&self, user: String) {
        let shared = self.shared.lock().unwrap();
        let state = shared.state.iter();
        let mut people = state.flat_map(|it| &it.contacts.people);
        let contact = people.find(|it| hex(&it.account) == user);
        if let Some(handle) = contact.map(|it| it.handle.clone()) {
            drop(shared);
            self.write_to(handle);
        }
    }

    /// Says this in `place`, if that is still in view. Returns whether it is.
    pub fn say(&self, place: Place, text: String) -> bool {
        if !self.is_in_view(&place) {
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

    /// As [`Self::say`], once these files are there.
    pub fn send_files(&self, place: Place, text: String, files: Vec<NewFile>) -> bool {
        if !self.is_in_view(&place) {
            return false;
        }
        let files = files.into_iter().map(Into::into).collect();
        self.update(move |client| client.send_files(&place.channel, &text, files));
        true
    }

    /// Why the user cannot send this file in the place in view, if so.
    pub fn check_file(&self, name: String, size: u64) -> Option<String> {
        let shared = self.shared.lock().unwrap();
        shared.view.as_ref()?.check_file(&name, size).err()
    }

    /// Gives up something in [`Screen::sending`].
    pub fn cancel_sending(&self, place: Place, id: u64) {
        self.update(move |client| client.cancel_sending(&place.channel, id));
    }

    /// Asks for a file or a glimpse of one in the place in view. The listener
    /// gets it. Asking again does no harm.
    pub fn load_file(&self, id: String) {
        let found = {
            let shared = self.shared.lock().unwrap();
            let found = shared.log().and_then(|it| it.file(&id));
            found.map(|(file, part)| (file.clone(), part.clone()))
        };
        if let Some((file, part)) = found {
            self.update(move |client| client.load_file(&file, &part));
        }
    }

    /// Deletes a message in `place` for everyone. See [`Line::may_erase`].
    pub fn erase(&self, place: Place, number: u64) {
        self.update(move |client| client.erase(&place.channel, number));
    }

    /// Tells the server's owners about someone in `place`, and about a message
    /// of theirs if there is a `number` or `text`. Its files go along. The
    /// answer is a notice.
    pub fn report(&self, place: Place, user: String, number: u64, text: String, reason: String) {
        if let Some(user) = parse_user(&user) {
            let key = (place.server, place.channel);
            let files = {
                let shared = self.shared.lock().unwrap();
                let log = shared.logs.get(&key).filter(|_| number != 0);
                log.map(|it| it.files_of(number).to_vec())
            };
            let files = files.unwrap_or_default();
            self.update(move |client| {
                client.report(&key.1, user, number, (&text, &files), &reason);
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
            shared.log().is_some_and(Log::is_full)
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

    /// Shows people where the user is in voice what the film gets, until its end
    /// or [`Self::stop_share`]. The source is told when that is over, which may
    /// be at once.
    pub fn share(
        &self,
        is_camera: bool,
        has_sound: bool,
        source: Arc<dyn ShareSource>,
    ) -> Arc<ShareFilm> {
        let (film, capture) = ShareFilm::new(is_camera, has_sound, source);
        self.order(Order::Share(capture));
        film
    }

    pub fn stop_share(&self, place: u32) {
        self.update(move |client| client.stop_share(place as usize));
    }

    /// Watches something in full size, and whatever else in the small one.
    pub fn watch(&self, number: u32) {
        self.update(move |client| client.enlarge(number));
    }

    pub fn stop_watching(&self, number: u32) {
        self.update(move |client| client.watch(number, None));
    }

    /// The newest picture of something in [`Screen::shares`].
    pub fn picture(&self, id: ShareId) -> Option<Arc<Still>> {
        let shared = self.shared.lock().unwrap();
        let pictures = shared.pictures.as_ref()?.borrow();
        let picture = match id {
            ShareId::Other { number } => pictures.others.get(&number),
            ShareId::Own { place } => pictures.own.get(&(place as usize)),
        };
        picture.map(|it| Arc::new(Still(Arc::clone(it))))
    }

    /// Asks for a link that lets so many people into a channel, or without one
    /// into the server. Owners can show them what was said there before.
    pub fn create_invite(&self, people: u32, channel: String, history: bool) {
        self.update(move |client| client.create_invite(people, &channel, history));
    }

    pub fn dismiss_invite(&self) {
        self.update(|client| client.dismiss_invite());
    }

    /// Ends the invite whose link is shown.
    pub fn cancel_invite(&self) {
        self.update(|client| {
            if let Some(code) = client.state().invite.as_ref().map(|it| it.code.clone()) {
                client.cancel_invite(&code);
                client.dismiss_invite();
            }
        });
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
    fn is_in_view(&self, place: &Place) -> bool {
        let shared = self.shared.lock().unwrap();
        let now = &shared.screen.place;
        (&now.server, &now.channel) == (&place.server, &place.channel)
    }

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
    /// Whether they look at the first page although they are in a channel.
    at_home: bool,
    attentive: bool,
    /// The tags of those that may still be shown.
    alerts: BTreeSet<String>,
    /// The server to remember once the user gets in.
    arriving: Option<String>,
    /// Why there is no engine, if there should be one.
    problem: Option<String>,
    recent: Vec<String>,
    alias: String,
    captions: bool,
    layout: Layout,
    /// Those that the user may enter, as far as the servers said, and others
    /// where they were.
    channels: BTreeMap<String, Vec<Channel>>,
    /// Servers with messages that the user has not looked at.
    unread: BTreeSet<String>,
    log_version: u64,
}

enum News {
    State,
    Talk(Talk),
    Object(Object),
    Pictures,
}

impl Worker {
    async fn run(mut self, mut inbox: UnboundedReceiver<Order>) {
        loop {
            tokio::select! {
                order = inbox.recv() => match order {
                    Some(order) => self.obey(order),
                    None => return,
                },
                news = news(&mut self.engine) => {
                    let is_picture = matches!(news, News::Pictures);
                    self.learn(news);
                    if is_picture {
                        continue;
                    }
                }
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
            Order::Home(on) => self.at_home = on,
            Order::Attentive(on) => {
                self.attentive = on;
                self.update(move |client| client.set_attentive(on));
            }
            Order::DeclineInvite => self.decline(),
            Order::Share(capture) => {
                if let Some(engine) = &self.engine {
                    engine.remote().share(capture);
                }
            }
            Order::Update(change) => self.update(change),
        }
    }

    fn update(&self, change: impl FnOnce(&mut Client) + Send + 'static) {
        if let Some(engine) = &self.engine {
            engine.update(change);
        }
    }

    fn decline(&mut self) {
        let Some(engine) = &self.engine else {
            return;
        };
        let (admitted, at_home) = {
            let state = engine.state.borrow();
            (state.is_admitted(), state.server == self.home)
        };
        engine.update(Client::decline_invite);
        match (admitted, at_home) {
            (true, _) => {}
            // There is nothing else for a stranger.
            (false, true) => self.leave(),
            (false, false) => {
                let home = self.home.clone();
                engine.update(move |client| client.show(&home, ""));
            }
        }
    }

    fn leave(&mut self) {
        // Lets go of the sound devices before they are opened again.
        self.engine = None;
        self.arriving = None;
        self.problem = None;
        self.layout = Layout::default();
        self.at_home = false;
        self.channels.clear();
        self.unread.clear();
        for tag in std::mem::take(&mut self.alerts) {
            self.listener.calm(tag);
        }
        let mut shared = self.shared.lock().unwrap();
        shared.logs.clear();
        shared.state = None;
        shared.view = None;
        shared.pictures = None;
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
            rings: false,
            // Others could see the phone's IP address.
            direct_voice: false,
            hearing: None,
        });
        match engine {
            Ok(engine) => {
                let attentive = self.attentive;
                engine.update(move |client| client.set_attentive(attentive));
                self.shared.lock().unwrap().pictures = Some(engine.pictures.clone());
                self.engine = Some(engine);
            }
            Err(err) => self.problem = Some(format!("{err:#}")),
        }
    }

    fn learn(&mut self, news: News) {
        match news {
            News::State => self.look(),
            News::Pictures => self.listener.pictures(),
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
                if let Erase::Channel { server, channel } = &erase
                    && let Some(channels) = self.channels.get_mut(server)
                {
                    channels.retain(|it| it.name != *channel);
                }
            }
            News::Talk(Talk::Alert(it)) => {
                self.alerts.insert(it.tag.clone());
                self.listener.alert(Notice {
                    tag: it.tag,
                    server: it.server,
                    scope: it.scope,
                    title: it.title,
                    body: it.body,
                });
            }
            News::Talk(Talk::File(it)) => self.listener.file(hex(&it.id), it.state.into()),
            News::Talk(Talk::Calm(tag)) => {
                self.alerts.remove(&tag);
                self.listener.calm(tag);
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
        if state.is_online() {
            let entry = self.channels.entry(state.server.clone()).or_default();
            let before = std::mem::replace(entry, state.channels.clone());
            // Not listed, but the user may be there.
            let more = state.mentioned.iter().chain([&state.channel]).cloned();
            let more = more.filter(|it| !it.is_empty()).map(|name| Channel {
                name,
                ..Default::default()
            });
            let was_free = |it: &Channel| !it.private && !it.granted && !state.is_guest;
            for channel in before.into_iter().filter(was_free).chain(more) {
                if !entry.iter().any(|it| it.name == channel.name) {
                    entry.push(channel);
                }
            }
        }
        let shared = self.shared.lock().unwrap();
        let known = shared.state.as_ref().map(|it| &it.contacts);
        // Messages offer what fits their authors.
        self.log_version += u64::from(known != Some(&state.contacts));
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
            if phone.is_none() && (self.at_home || state.channel.is_empty()) {
                screen.show_home(&state);
            }
            screen.book = Book::of(&state);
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
            let layout = || {
                let names = site.channels().cloned();
                let channels = names.map(|name| Channel {
                    name,
                    ..Default::default()
                });
                channels.collect()
            };
            let known = self.channels.get(&site.url).cloned();
            let rooms = known.unwrap_or_else(layout).into_iter().map(|it| Room {
                shown: shown && it.name == state.channel,
                mentioned: shown && state.mentioned.contains(&it.name),
                talking: voice.in_voice && (&voice.server, &voice.channel) == (&site.url, &it.name),
                private: it.private,
                can_invite: shown && (state.is_owner || it.can_invite),
                granted: it.granted,
                name: it.name,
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
        Ok(()) = engine.pictures.changed() => News::Pictures,
        else => std::future::pending().await,
    }
}
