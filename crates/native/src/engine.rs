use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime};

use anyhow::Result;
use beamspeak_core::{
    Call, Client, Frames, Grant, Guest, Identity, Object, Output, PassProblem, Sound, State,
    Status, TICK, Talk, hex, parse_server,
};
use beamspeak_voice::mixer::Mixer;
use beamspeak_voice::proximity::Hearing;
use tokio::sync::{mpsc, watch};
use tokio::task::AbortHandle;
use tokio::time::{MissedTickBehavior, interval};

use crate::audio::{Audio, AudioEvent, AudioThread, Wanted};
use crate::captions::{self, Caption, CaptionThread, Recognizer};
use crate::link::{Link, LinkCommand, LinkEvent};
use crate::shares::{Capture, Gallery, Pictures, ShareLink};
use crate::sign_in;
use crate::socket::{self, SocketEvent};

/// Packets waiting for one voice link. A stalled link loses audio rather
/// than playing it late.
const LINK_QUEUE: usize = 32;
const INPUT_BATCH: usize = 64;

pub struct Config {
    /// The server, or an invite link to it.
    pub url: String,
    pub identity: Identity,
    /// What others should call the user. May be empty.
    pub alias: String,
    /// For servers that need one. Replace it with [`Client::set_pass`]
    /// before it expires.
    pub pass: Option<Vec<u8>>,
    pub audio: Box<dyn Audio>,
    /// Makes captions of what the user says.
    pub recognizer: Option<Box<dyn Recognizer>>,
    /// Whether to begin with captions on.
    pub captions: bool,
    /// How loud the user must be to transmit, in dB of full scale.
    pub gate_db: f32,
    /// Whether to sound when someone calls. Phones have their own way.
    pub rings: bool,
    /// Whether to use voice on servers without a relay, where others in voice
    /// can see this machine's IP address.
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
    /// What the user watches and shares.
    pub pictures: watch::Receiver<Pictures>,
    /// See [`Client::access`].
    pub access: watch::Receiver<BTreeMap<String, Status>>,
    /// What the server or the channel shares, whenever it changes.
    pub objects: mpsc::UnboundedReceiver<Object>,
    inputs: Inputs,
    thread: Option<JoinHandle<()>>,
}

impl Engine {
    pub fn start(config: Config) -> Result<Self> {
        let (url, invite) = parse_server(&config.url);
        let key = hex(&config.identity.public_key());
        let mut client = Client::new(config.identity.clone(), &url, config.hearing);
        client.allow_direct_voice(config.direct_voice);
        client.set_alias(&config.alias);
        let invited = invite.is_some();
        client.set_invite(invite.unwrap_or_default());
        client.set_captions(config.captions && config.recognizer.is_some());
        if let Some(pass) = config.pass {
            client.set_pass(pass);
        }
        let (state_sender, state) = watch::channel(client.state().clone());
        let (voice_sender, voice) = watch::channel(client.voice().clone());
        let (phone_sender, phone) = watch::channel(None);
        let (call_sender, call) = watch::channel(None);
        let (chat_sender, chat) = mpsc::unbounded_channel();
        let (guests_sender, guests) = watch::channel(Vec::new());
        let (pictures_sender, pictures) = watch::channel(Pictures::default());
        let (access_sender, access) = watch::channel(BTreeMap::new());
        let (objects_sender, objects) = mpsc::unbounded_channel();
        let (inputs, inbox) = mpsc::unbounded_channel();
        let (wanted, wanted_receiver) = std::sync::mpsc::channel();
        let mixer = Arc::new(Mutex::new(Mixer::default()));

        let (heard_sender, heard) = std::sync::mpsc::sync_channel(captions::QUEUE);
        let report = inputs.clone();
        let captions = config.recognizer.map(|recognizer| CaptionThread {
            recognizer,
            heard,
            report: Box::new(move |caption| drop(report.send(Input::Caption(caption)))),
        });

        let report = inputs.clone();
        let audio = AudioThread {
            audio: config.audio,
            gate_db: config.gate_db,
            mixer: Arc::clone(&mixer),
            wanted: wanted_receiver,
            captions: captions.is_some().then_some(heard_sender),
            report: Box::new(move |event| drop(report.send(Input::Audio(event)))),
        };
        let driver = Driver {
            url,
            key,
            identity: config.identity,
            code: None,
            signing_in: None,
            invited,
            connection: 0,
            socket_task: None,
            client,
            state: state_sender,
            voice: voice_sender,
            phone: phone_sender,
            call: call_sender,
            chat: chat_sender,
            guests: guests_sender,
            access: access_sender,
            objects: objects_sender,
            inputs: inputs.clone(),
            // Replaced as soon as the driver dials.
            socket: mpsc::unbounded_channel().0,
            links: HashMap::new(),
            share_link: None,
            captures: BTreeMap::new(),
            pictures: Arc::new(pictures_sender),
            mixer,
            wanted,
            rings: config.rings,
            told: None,
        };

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let audio = std::thread::Builder::new()
            .name("beamspeak-audio".into())
            .spawn(|| audio.run())?;
        let captions = captions.map(|captions| {
            std::thread::Builder::new()
                .name("beamspeak-captions".into())
                .spawn(|| captions.run())
        });
        let captions = captions.transpose()?;
        let thread = std::thread::Builder::new()
            .name("beamspeak".into())
            .spawn(move || {
                runtime.block_on(driver.run(inbox));
                runtime.shutdown_background();
                for thread in [Some(audio), captions].into_iter().flatten() {
                    let _ = thread.join();
                }
            })?;
        Ok(Self {
            state,
            voice,
            phone,
            call,
            chat,
            guests,
            pictures,
            access,
            objects,
            inputs,
            thread: Some(thread),
        })
    }

    /// Has the user sign in with their browser, if [`Status::SignIn`] asks for
    /// that, and then connects again.
    pub fn sign_in(&self) {
        let _ = self.inputs.send(Input::SignIn);
    }

    /// Takes the code from [`beamspeak_core::sign_in_link`], for apps that open
    /// that page themselves, and connects again.
    pub fn signed_in(&self, code: String) {
        if let Status::SignIn(accounts) = &self.state.borrow().status {
            let _ = self.inputs.send(Input::SignedIn(accounts.clone(), code));
        }
    }

    /// Applies what the user wants, soon.
    pub fn update(&self, change: impl FnOnce(&mut Client) + Send + 'static) {
        let _ = self.inputs.send(Input::Update(Box::new(change)));
    }

    pub fn remote(&self) -> Remote {
        Remote(self.inputs.clone())
    }
}

/// Changes the client for as long as its [`Engine`] exists.
#[derive(Clone)]
pub struct Remote(Inputs);

impl Remote {
    /// See [`Engine::update`].
    pub fn update(&self, change: impl FnOnce(&mut Client) + Send + 'static) {
        let _ = self.0.send(Input::Update(Box::new(change)));
    }

    /// Shows this to people wherever the user is in voice, until they or the
    /// client end that.
    pub fn share(&self, capture: Capture) {
        let _ = self.0.send(Input::Share(capture));
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.inputs.send(Input::Stop);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

type Inputs = mpsc::UnboundedSender<Input>;

/// Everything that can happen to a client.
enum Input {
    Update(Box<dyn FnOnce(&mut Client) + Send>),
    Share(Capture),
    /// By the number of the connection.
    Socket(u64, SocketEvent),
    /// From the account service at this URL.
    Pass(String, Result<Grant, PassProblem>),
    Keys([u8; 32], Option<Vec<u8>>),
    Contacts([u8; 32], Result<Vec<u8>, String>),
    SignIn,
    /// The user did, at this URL, and came back with a code.
    SignedIn(String, String),
    Link(u64, LinkEvent),
    Audio(AudioEvent),
    Caption(Caption),
    Stop,
}

/// Feeds the client and carries out what it asks for.
struct Driver {
    url: String,
    /// The user's public key, in hexadecimal.
    key: String,
    identity: Identity,
    /// Links this device at an account service, the next time that one is asked
    /// for a pass.
    code: Option<(String, String)>,
    signing_in: Option<AbortHandle>,
    /// Whether the user came with an invite.
    invited: bool,
    /// Counts connections, so that news from an earlier one can be ignored.
    connection: u64,
    socket_task: Option<AbortHandle>,
    client: Client,
    state: watch::Sender<State>,
    voice: watch::Sender<State>,
    phone: watch::Sender<Option<State>>,
    call: watch::Sender<Option<State>>,
    chat: mpsc::UnboundedSender<Talk>,
    guests: watch::Sender<Vec<Guest>>,
    access: watch::Sender<BTreeMap<String, Status>>,
    objects: mpsc::UnboundedSender<Object>,
    inputs: Inputs,
    socket: mpsc::UnboundedSender<Vec<u8>>,
    links: HashMap<u64, Transport>,
    /// The connection for what people share.
    share_link: Option<ShareLink>,
    /// What the user shares, by place.
    captures: BTreeMap<usize, Capture>,
    pictures: Gallery,
    mixer: Arc<Mutex<Mixer>>,
    wanted: std::sync::mpsc::Sender<Wanted>,
    rings: bool,
    /// What the audio thread was told last.
    told: Option<Wanted>,
}

impl Driver {
    async fn run(mut self, mut inbox: mpsc::UnboundedReceiver<Input>) {
        self.dial(Duration::ZERO);
        let mut inputs = Vec::new();
        let mut tick = interval(TICK);
        let mut last = SystemTime::now();
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                // Together, as sharing the new state takes longer.
                _ = inbox.recv_many(&mut inputs, INPUT_BATCH) => {
                    for input in inputs.drain(..) {
                        if let Input::Stop = input {
                            return;
                        }
                        self.handle(input);
                        // Apply key changes before the next audio packet in this batch.
                        self.carry_out();
                    }
                }
                _ = tick.tick() => {
                    let now = SystemTime::now();
                    let elapsed = now.duration_since(last).unwrap_or(TICK);
                    last = now;
                    if elapsed > Duration::from_secs(15) && self.socket_task.is_some() {
                        self.socket_event(SocketEvent::Closed("connection interrupted".into()));
                    }
                    self.client.tick_elapsed(elapsed);
                    self.carry_out();
                }
            }
            self.publish();
        }
    }

    fn handle(&mut self, input: Input) {
        match input {
            Input::Update(change) => change(&mut self.client),
            Input::Share(capture) => self.share(capture),
            Input::Socket(connection, event) if connection == self.connection => {
                self.socket_event(event);
            }
            Input::Socket(..) => {}
            Input::Pass(accounts, pass) => self.client.got_pass(&accounts, pass),
            Input::Keys(id, keys) => self.client.got_keys(id, keys),
            Input::Contacts(id, answer) => self.client.got_contacts(id, answer),
            Input::SignIn => self.sign_in(),
            Input::SignedIn(accounts, code) => {
                self.code = Some((accounts, code));
                self.reconnect("signing in");
            }
            Input::Link(link, event) => self.link_event(link, event),
            Input::Audio(event) => self.audio_event(event),
            Input::Caption(Caption::Text {
                capture,
                text,
                done,
            }) => {
                if capture == self.client.capture_id() {
                    self.client.caption(&text, done);
                }
            }
            Input::Caption(Caption::Failed(why)) => self.client.caption_failed(&why),
            Input::Stop => {}
        }
    }

    fn reconnect(&mut self, why: &str) {
        self.client.closed(why);
        self.dial(Duration::ZERO);
    }

    fn socket_event(&mut self, event: SocketEvent) {
        match event {
            SocketEvent::Opened => self.client.opened(),
            SocketEvent::Received(message) => self.client.received(&message),
            SocketEvent::Closed(reason) => {
                self.connection += 1;
                if let Some(task) = self.socket_task.take() {
                    task.abort();
                }
                if let Some(delay) = self.client.closed(&reason) {
                    self.dial(delay);
                }
            }
        }
    }

    fn link_event(&mut self, link: u64, event: LinkEvent) {
        match event {
            LinkEvent::Described(sdp) => self.client.link_described(link, sdp),
            LinkEvent::Connected => self.client.link_connected(link),
            LinkEvent::Failed => self.client.link_failed(link),
        }
    }

    fn audio_event(&mut self, event: AudioEvent) {
        match event {
            AudioEvent::Packet { capture, data } => {
                if capture != self.client.capture_id() {
                    return;
                }
                for link in self.client.listeners() {
                    if let Some(transport) = self.links.get(&link)
                        && let Some(sealed) = transport.frames.lock().unwrap().encrypt(&data)
                    {
                        let _ = transport.commands.try_send(LinkCommand::Packet(sealed));
                    }
                }
            }
            AudioEvent::Speaking { me, sources } => self.client.set_speaking(me, &sources),
            AudioEvent::Status(status) => self.client.set_audio(status),
        }
    }

    fn carry_out(&mut self) {
        if self.client.should_disconnect() {
            self.socket_event(SocketEvent::Closed("login did not complete".into()));
        }
        while let Some(output) = self.client.poll() {
            match output {
                Output::Send(message) => drop(self.socket.send(message)),
                Output::Open {
                    link,
                    call: Call::Shares,
                } => self.open_shares(link),
                Output::Video {
                    link,
                    place,
                    number,
                    key,
                } => {
                    if let Some(shares) = self.share_link.as_ref().filter(|it| it.id == link) {
                        shares.install(place, number, key.as_bytes());
                    }
                }
                Output::Open { link, call } => self.open_link(link, call),
                Output::Answer { link, sdp } => {
                    if let Some(shares) = self.share_link.as_ref().filter(|it| it.id == link) {
                        shares.answer(sdp);
                    } else if let Some(transport) = self.links.get(&link) {
                        let _ = transport.commands.try_send(LinkCommand::Answer(sdp));
                    }
                }
                Output::Media {
                    link,
                    sender,
                    voice_id,
                    key,
                } => {
                    if let Some(transport) = self.links.get(&link) {
                        let mut frames = transport.frames.lock().unwrap();
                        if sender {
                            frames.set_sender(voice_id, key.as_bytes());
                        } else {
                            frames.set_receiver(voice_id, key.as_bytes());
                        }
                    }
                }
                // The link shuts down once nobody can send it commands.
                Output::Close { link } => {
                    self.links.remove(&link);
                    self.share_link.take_if(|it| it.id == link);
                }
                Output::Chat(chat) => drop(self.chat.send(Talk::Chat(chat))),
                Output::Erase(erase) => drop(self.chat.send(Talk::Erase(erase))),
                Output::Alert(alert) => drop(self.chat.send(Talk::Alert(alert))),
                Output::Calm(tag) => drop(self.chat.send(Talk::Calm(tag))),
                Output::File(loaded) => drop(self.chat.send(Talk::File(loaded))),
                Output::Object(object) => drop(self.objects.send(object)),
                Output::GetPass(accounts) => self.get_pass(accounts),
                Output::Keys {
                    accounts,
                    id,
                    request,
                } => {
                    let inputs = self.inputs.clone();
                    tokio::task::spawn_blocking(move || {
                        let keys = sign_in::ask(&accounts, "keys", &request).ok();
                        let _ = inputs.send(Input::Keys(id, keys));
                    });
                }
                Output::Contacts {
                    accounts,
                    id,
                    request,
                } => {
                    let inputs = self.inputs.clone();
                    tokio::task::spawn_blocking(move || {
                        let answer = sign_in::ask(&accounts, "contacts", &request);
                        let _ = inputs.send(Input::Contacts(id, answer));
                    });
                }
                Output::Reconnect => self.reconnect("accepting the invite"),
            }
        }
    }

    fn get_pass(&mut self, accounts: String) {
        let code = self.code.take_if(|(from, _)| *from == accounts);
        let (key, inputs) = (self.key.clone(), self.inputs.clone());
        let identity = self.identity.clone();
        let url = accounts.clone();
        let request = tokio::task::spawn_blocking(move || {
            let code = code.as_ref().map(|(_, code)| code.as_str());
            sign_in::get_pass(&accounts, &key, code).and_then(|grant| {
                if let Some(request) = identity.refill(&grant).map_err(PassProblem::Failed)? {
                    let answer =
                        sign_in::ask(&accounts, "keys", &request).map_err(PassProblem::Failed)?;
                    identity
                        .refilled(&request, &answer)
                        .map_err(PassProblem::Failed)?;
                }
                Ok(grant)
            })
        });
        tokio::spawn(async move {
            let pass = match tokio::time::timeout(Duration::from_secs(20), request).await {
                Ok(Ok(pass)) => pass,
                _ => Err(PassProblem::Failed("could not get a pass in time".into())),
            };
            let _ = inputs.send(Input::Pass(url, pass));
        });
    }

    fn sign_in(&mut self) {
        let state = self.client.state();
        let Status::SignIn(accounts) = state.status.clone() else {
            return;
        };
        // Whoever asks again has probably closed the page.
        if let Some(earlier) = self.signing_in.take() {
            earlier.abort();
        }
        let (key, alias) = (self.key.clone(), state.alias.clone());
        let (inputs, invited) = (self.inputs.clone(), self.invited);
        let task = tokio::spawn(async move {
            match sign_in::sign_in(&accounts, &key, &alias, invited).await {
                Ok(code) => drop(inputs.send(Input::SignedIn(accounts, code))),
                Err(err) => eprintln!("cannot sign in: {err:#}"),
            }
        });
        self.signing_in = Some(task.abort_handle());
    }

    /// Shares the new state with everyone who depends on it.
    fn publish(&mut self) {
        // Outside of the lock, which the audio thread needs.
        let gains = self.client.gains();
        self.mixer.lock().unwrap().set_gains(gains);

        self.follow_shares();
        share(&self.access, &self.client.access());
        share(&self.guests, &self.client.guests());
        share(&self.state, self.client.state());
        share(&self.phone, &self.client.phone().cloned());
        share(&self.call, &self.client.call().cloned());
        let state = self.client.voice();
        share(&self.voice, state);
        let wanted = Wanted {
            capture: self.client.capture_id(),
            in_voice: self.client.is_talking(),
            muted: state.muted,
            captions: state.captioning,
            sound: Sound::of(state).filter(|it| self.rings || *it != Sound::Ring),
        };
        if self.told != Some(wanted) {
            self.told = Some(wanted);
            let _ = self.wanted.send(wanted);
        }
    }

    fn share(&mut self, capture: Capture) {
        if let Some(place) = self.client.share(capture.kind, capture.sound.is_some()) {
            self.send_share(place, &capture);
            self.captures.insert(place, capture);
        }
    }

    fn send_share(&self, place: usize, capture: &Capture) {
        let inputs = self.inputs.clone();
        let ended = move || {
            let stop = move |client: &mut Client| client.stop_share(place);
            let _ = inputs.send(Input::Update(Box::new(stop)));
        };
        if let Some(link) = &self.share_link {
            link.send(place, capture, ended);
        }
    }

    fn open_shares(&mut self, id: u64) {
        let inputs = self.inputs.clone();
        self.share_link = Some(ShareLink::open(
            id,
            self.client.ice_servers(&Call::Shares).to_vec(),
            Arc::clone(&self.mixer),
            self.pictures.clone(),
            move |event| drop(inputs.send(Input::Link(id, event))),
        ));
        for (place, capture) in &self.captures {
            self.send_share(*place, capture);
        }
    }

    /// Stops capturing what is not shared any more, and forgets old pictures.
    fn follow_shares(&mut self) {
        let voice = self.client.voice();
        let places: Vec<_> = voice.sharing().filter_map(|it| it.place).collect();
        self.captures.retain(|place, _| places.contains(place));
        let watched = voice.shares.iter().filter(|it| it.watching.is_some());
        let watched: Vec<_> = watched.map(|it| it.number).collect();
        self.pictures.send_if_modified(|pictures| {
            let count = |it: &Pictures| it.others.len() + it.own.len();
            let before = count(pictures);
            pictures.others.retain(|number, _| watched.contains(number));
            pictures.own.retain(|place, _| places.contains(place));
            count(pictures) != before
        });
    }

    /// Connects to the server after `delay`.
    fn dial(&mut self, delay: Duration) {
        let (socket, outgoing) = mpsc::unbounded_channel();
        self.socket = socket;
        self.connection += 1;
        let connection = self.connection;
        let (url, inputs) = (self.url.clone(), self.inputs.clone());
        let task = tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            let report = |event| drop(inputs.send(Input::Socket(connection, event)));
            socket::run(&url, outgoing, report).await;
        });
        if let Some(previous) = self.socket_task.replace(task.abort_handle()) {
            previous.abort();
        }
    }

    fn open_link(&mut self, id: u64, call: Call) {
        let (commands, receiver) = mpsc::channel(LINK_QUEUE);
        let frames = Arc::new(Mutex::new(Frames::new()));
        self.links.insert(
            id,
            Transport {
                commands,
                frames: frames.clone(),
            },
        );
        let inputs = self.inputs.clone();
        let ice_servers = self.client.ice_servers(&call).to_vec();
        let link = Link {
            frames,
            id,
            call,
            ice_servers,
            mixer: Arc::clone(&self.mixer),
            commands: receiver,
            report: Box::new(move |event| drop(inputs.send(Input::Link(id, event)))),
        };
        tokio::spawn(link.run());
    }
}

struct Transport {
    commands: mpsc::Sender<LinkCommand>,
    frames: Arc<Mutex<Frames>>,
}

/// Tells the others only if there is something new.
fn share<T: PartialEq + Clone>(sender: &watch::Sender<T>, value: &T) {
    sender.send_if_modified(|published| {
        let changed = published != value;
        if changed {
            published.clone_from(value);
        }
        changed
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use beamspeak_protocol::{Body, Envelope, Message, ServerHello};
    use futures_util::{SinkExt, StreamExt};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::time::timeout;
    use tokio_tungstenite::{accept_async, tungstenite::Message as Frame};

    #[tokio::test]
    async fn a_denial_between_sockets_cancels_the_delayed_dial() {
        timeout(Duration::from_secs(5), async {
            let chat = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let service = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let accounts = format!("http://{}", service.local_addr().unwrap());
            let (audio, _recorder) = crate::synthetic::ToneAudio::new(440.0);
            let mut engine = Engine::start(Config {
                url: format!("ws://{}", chat.local_addr().unwrap()),
                identity: Identity::from_seed([17; 32]),
                alias: String::new(),
                pass: None,
                audio: Box::new(audio),
                recognizer: None,
                captions: false,
                gate_db: -40.0,
                rings: false,
                direct_voice: false,
                hearing: None,
            })
            .unwrap();
            let mut socket = accept_async(chat.accept().await.unwrap().0).await.unwrap();
            while !matches!(socket.next().await.unwrap().unwrap(), Frame::Binary(_)) {}
            let hello = Body::ServerHello(ServerHello {
                accounts: accounts.clone(),
                ..Default::default()
            });
            let bytes = Envelope::new(0, hello).encode_to_vec();
            socket.send(Frame::Binary(bytes.into())).await.unwrap();
            let (mut request, _) = service.accept().await.unwrap();
            assert!(request.read(&mut [0; 1024]).await.unwrap() > 0);
            drop(socket);
            engine
                .state
                .wait_for(|state| matches!(state.status, Status::Offline(_)))
                .await
                .unwrap();
            request
                .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")
                .await
                .unwrap();
            engine
                .state
                .wait_for(|state| matches!(&state.status, Status::SignIn(url) if url == &accounts))
                .await
                .unwrap();
            assert!(
                timeout(Duration::from_millis(500), chat.accept())
                    .await
                    .is_err()
            );
        })
        .await
        .unwrap();
    }
}
