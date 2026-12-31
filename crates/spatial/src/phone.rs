//! The user's phone, for private conversations and calls.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use beamspeak_core::{ContactAction, Entry, Relation, Talk, is_direct};
use bevy::prelude::*;
use tokio::sync::mpsc::UnboundedReceiver;

use crate::hud::{Action, button, panel, show_face};
use crate::look::{Fonts, LINE, MUTED, PANEL, SYSTEM, TEXT, name_color};
use crate::pictures::Pictures;
use crate::touch::TouchScreen;
use crate::world::{Client, Person, Player, Typing};

const REQUESTS_LISTED: usize = 2;
const CONVERSATIONS_LISTED: usize = 6;
const CONTACTS_LISTED: usize = 4;
const NEARBY_LISTED: usize = 3;
const LETTERS_SHOWN: usize = 600;
/// The largest that pictures in messages get.
const PICTURE: (f32, f32) = (270.0, 200.0);

/// What is on it.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum View {
    /// It is in the pocket.
    #[default]
    Away,
    List,
    /// The conversation with this scope.
    Chat(String),
}

#[derive(Resource, Default)]
pub struct Phone {
    pub(crate) view: View,
    /// With whom the user wants to talk, until the server has found them.
    wanted: Option<BTreeSet<String>>,
    /// Why that did not work.
    problem: String,
    /// The latest of each conversation, by scope.
    pub(crate) messages: HashMap<String, VecDeque<Entry>>,
    /// Counts changes of these.
    pub(crate) version: u64,
    /// What the rows of the list stand for: scopes, handles of contacts, and the
    /// accounts of people nearby and of those who ask to be contacts.
    listed: Vec<String>,
    contacts: Vec<String>,
    nearby: Vec<[u8; 32]>,
    asking: Vec<[u8; 32]>,
    /// The server and scope of each call that rings.
    calls: Vec<(String, String)>,
}

impl Phone {
    pub(crate) fn record(&mut self, scope: String, entry: Entry, earlier: bool) {
        let messages = self.messages.entry(scope).or_default();
        if earlier {
            messages.push_front(entry);
        } else {
            messages.push_back(entry);
        }
        self.version += 1;
    }

    pub fn is_out(&self) -> bool {
        self.view != View::Away
    }

    pub(crate) fn turn_to(&mut self, view: View, typing: &mut Typing) {
        // What was meant for one place must not get to another.
        typing.0 = None;
        self.view = view;
        self.wanted = None;
        self.problem.clear();
    }

    /// Takes it out, or puts it away. A call goes on.
    pub fn toggle(&mut self, client: &Client, typing: &mut Typing) {
        if self.is_out() {
            self.turn_to(View::Away, typing);
            client.0.update(|client| client.close_direct());
            return;
        }
        let call = client.0.call.borrow().as_ref().map(|it| it.channel.clone());
        match call {
            Some(scope) => self.show(scope, client, typing),
            None => self.turn_to(View::List, typing),
        }
    }

    /// From a conversation to the list, and from there into the pocket.
    pub fn back(&mut self, client: &Client, typing: &mut Typing) {
        if let View::Chat(_) = self.view {
            self.turn_to(View::List, typing);
            client.0.update(|client| client.close_direct());
        } else if self.is_out() {
            self.toggle(client, typing);
        }
    }

    fn show(&mut self, scope: String, client: &Client, typing: &mut Typing) {
        self.turn_to(View::Chat(scope.clone()), typing);
        client.0.update(move |client| client.show_direct(&scope));
    }

    pub fn show_listed(&mut self, index: usize, client: &Client, typing: &mut Typing) {
        if let Some(scope) = self.listed.get(index).cloned() {
            self.show(scope, client, typing);
        }
    }

    pub fn write_to_contact(&mut self, index: usize, client: &Client) {
        if let Some(handle) = self.contacts.get(index).cloned() {
            self.write_to(&handle, client);
        }
    }

    /// Asks someone nearby to be a contact.
    pub fn ask_nearby(&self, index: usize, client: &Client) {
        if let Some(account) = self.nearby.get(index).copied() {
            let action = ContactAction::Ask(account);
            client.0.update(move |client| client.contact(action));
        }
    }

    /// Accepts or declines someone who asked to be a contact.
    pub fn answer(&self, index: usize, accepts: bool, client: &Client) {
        if let Some(account) = self.asking.get(index).copied() {
            let action = match accepts {
                true => ContactAction::Ask(account),
                false => ContactAction::Decline(account),
            };
            client.0.update(move |client| client.contact(action));
        }
    }

    pub fn take_call(&mut self, index: usize, client: &Client, typing: &mut Typing) {
        if let Some((server, scope)) = self.calls.get(index).cloned() {
            self.turn_to(View::Chat(scope.clone()), typing);
            client
                .0
                .update(move |client| client.answer(&server, &scope));
        }
    }

    pub fn refuse_call(&self, index: usize, client: &Client) {
        if let Some((server, scope)) = self.calls.get(index).cloned() {
            client
                .0
                .update(move |client| client.decline(&server, &scope));
        }
    }

    fn write_to(&mut self, names: &str, client: &Client) {
        let names = names.split([' ', ',']);
        let names = names.map(|it| it.trim_start_matches('@').to_string());
        let people: Vec<_> = names.filter(|it| !it.is_empty()).collect();
        self.wanted = Some(people.iter().map(|it| it.to_lowercase()).collect());
        self.problem.clear();
        client.0.update(move |client| client.open_direct(&people));
    }

    /// Joins voice in the conversation in view, or leaves it.
    pub fn talk(&self, client: &Client) {
        let View::Chat(scope) = self.view.clone() else {
            return;
        };
        client.0.update(move |client| {
            let shown = client.phone().filter(|phone| phone.channel == scope);
            if let Some(in_voice) = shown.map(|phone| phone.in_voice) {
                client.set_call(!in_voice);
            }
        });
    }

    /// Whether the user can only read the conversation in view.
    pub fn is_closed(&self, client: &Client) -> bool {
        let phone = client.0.phone.borrow();
        matches!(self.view, View::Chat(_)) && phone.as_ref().is_some_and(|it| it.closed.is_some())
    }

    /// Whether what the user has typed can be sent.
    pub fn is_ready(&self, client: &Client) -> bool {
        match &self.view {
            View::Chat(scope) => {
                (client.0.phone.borrow().as_ref())
                    .is_some_and(|phone| phone.channel == *scope && phone.is_online())
                    && !self.is_closed(client)
            }
            _ => client.0.state.borrow().is_online(),
        }
    }

    /// Does what the user typed the line for: writes to a conversation, begins
    /// one, or says something nearby.
    pub fn enter(&mut self, line: String, client: &Client) {
        if line.is_empty() {
            return;
        }
        match self.view.clone() {
            View::Away => client.0.update(move |client| client.utter(&line)),
            View::List => self.write_to(&line, client),
            View::Chat(scope) => client.0.update(move |client| {
                if client.phone().is_some_and(|it| it.channel == scope) {
                    client.say_direct(&line);
                }
            }),
        }
    }

    /// What typing is for now.
    pub fn purpose(&self, client: &Client) -> String {
        match self.view {
            View::Away => "say something nearby".into(),
            View::List => "write to a contact by @name".into(),
            View::Chat(_) => {
                let phone = client.0.phone.borrow();
                let name = phone.as_ref().map(|it| it.title()).unwrap_or_default();
                format!("write to {name}")
            }
        }
    }

    /// The words on the button that takes it out.
    pub fn news(&self, client: &Client) -> (&'static str, bool) {
        let state = client.0.state.borrow();
        let mut others = state.directs.values();
        if self.is_out() {
            ("Put phone away (P)", false)
        } else if !state.ringing.is_empty() {
            ("Someone is calling (P)", true)
        } else if client.0.call.borrow().is_some() {
            ("In a call (P)", true)
        } else if others.clone().any(|it| !it.talking.is_empty()) {
            ("Others are in a call (P)", true)
        } else if others.any(|it| it.is_unread()) {
            ("New message (P)", true)
        } else if !state.contacts.asking.is_empty() {
            ("Contact request (P)", true)
        } else {
            ("Phone (P)", false)
        }
    }
}

#[derive(Component)]
struct Screen;

pub fn plugin(app: &mut App) {
    app.init_resource::<Phone>()
        .init_resource::<Pictures>()
        .add_systems(Startup, build)
        .add_systems(Update, (receive, turn, place, show, tell).chain());
}

fn build(mut commands: Commands) {
    commands
        .spawn((Screen, panel(), GlobalZIndex(1)))
        .insert((
            BackgroundColor(PANEL.with_alpha(1.0)),
            BorderColor::all(LINE),
        ))
        .entry::<Node>()
        .and_modify(|mut node| {
            node.display = Display::None;
            node.overflow = Overflow::clip();
            node.border_radius = BorderRadius::all(px(26));
            node.border = UiRect::all(px(3));
            node.padding = UiRect::all(px(14));
            node.row_gap = px(6);
        });
}

/// Lets people nearby see it.
fn tell(phone: Res<Phone>, client: NonSend<Client>, mut told: Local<bool>) {
    let is_out = phone.is_out();
    if is_out != *told {
        *told = is_out;
        client.0.update(move |client| client.set_on_phone(is_out));
    }
}

/// Scopes from notifications that the user chose. Empty for the contacts.
pub struct Chosen(pub UnboundedReceiver<String>);

/// Shows what a notification is about. [`Chosen`] turns the phone to it.
pub fn look(client: &mut beamspeak_core::Client, scope: &str) {
    if is_direct(scope) {
        client.show_direct(scope);
    } else if scope.is_empty() {
        client.close_direct();
    } else {
        client.show_channel(scope);
    }
}

fn turn(
    chosen: Option<NonSendMut<Chosen>>,
    mut phone: ResMut<Phone>,
    mut typing: ResMut<Typing>,
    mut windows: Query<&mut Window>,
    mut panels: ResMut<crate::panels::Panels>,
) {
    let Some(mut chosen) = chosen else {
        return;
    };
    while let Ok(scope) = chosen.0.try_recv() {
        for mut window in &mut windows {
            window.focused = true;
        }
        if !scope.is_empty() && !is_direct(&scope) {
            panels.notify(&scope, &mut phone, &mut typing);
            continue;
        }
        panels.dismiss(&mut typing);
        if is_direct(&scope) {
            phone.turn_to(View::Chat(scope), &mut typing);
        } else if scope.is_empty() {
            phone.turn_to(View::List, &mut typing);
        }
    }
}

/// Beside the character, or over everything but the buttons on small screens.
fn place(
    phone: Res<Phone>,
    touch: Res<TouchScreen>,
    windows: Query<&Window>,
    mut screen: Single<&mut Node, With<Screen>>,
) {
    let display = if phone.is_out() {
        Display::Flex
    } else {
        Display::None
    };
    let upright = (windows.iter().next()).is_some_and(|it| it.width() < it.height());
    let (width, height, bottom) = match (touch.0, upright) {
        (true, true) => (percent(94), percent(66), px(190)),
        (true, false) => (px(320), percent(70), px(84)),
        (false, _) => (px(330), percent(64), px(120)),
    };
    let right = if touch.0 && upright {
        percent(3)
    } else {
        px(16)
    };
    let now = (display, width, height, bottom, right);
    let node = &mut **screen;
    if (
        node.display,
        node.width,
        node.height,
        node.bottom,
        node.right,
    ) != now
    {
        (
            node.display,
            node.width,
            node.height,
            node.bottom,
            node.right,
        ) = now;
    }
}

fn receive(
    mut client: NonSendMut<Client>,
    mut phone: ResMut<Phone>,
    mut typing: ResMut<Typing>,
    mut pictures: ResMut<Pictures>,
    mut images: ResMut<Assets<Image>>,
    mut panels: ResMut<crate::panels::Panels>,
) {
    if pictures.bypass_change_detection().receive(&mut images) {
        phone.version += 1;
    }
    while let Ok(talk) = client.0.chat.try_recv() {
        let chat = match talk {
            Talk::Chat(chat) => chat,
            Talk::Erase(erase) => {
                // Only the host's conversations are here.
                let host = client.0.state.borrow().server.clone();
                for (scope, messages) in &mut phone.messages {
                    messages.retain(|entry| !erase.covers(&host, scope, entry));
                }
                phone.version += 1;
                continue;
            }
            // Already handled, if there is a window.
            Talk::Alert(_) | Talk::Calm(_) => continue,
            Talk::File(loaded) => {
                panels.loaded(&loaded);
                pictures.loaded(loaded);
                continue;
            }
        };
        if chat.server != client.0.state.borrow().server {
            continue;
        }
        if !is_direct(&chat.channel)
            && phone.wanted.is_some()
            && let Entry::Notice(why) = &chat.entry
        {
            phone.wanted = None;
            phone.problem.clone_from(why);
        }
        if chat.channel != beamspeak_tower::CHANNEL {
            phone.record(chat.channel, chat.entry, chat.earlier);
        }
    }
    let found = phone.wanted.as_ref().and_then(|wanted| {
        let shown = client.0.phone.borrow();
        let shown = shown.as_ref()?;
        let direct = shown.directs.get(&shown.channel)?;
        let people: BTreeSet<_> = direct.people.iter().map(|it| it.to_lowercase()).collect();
        (people == *wanted).then(|| shown.channel.clone())
    });
    if let Some(scope) = found {
        phone.turn_to(View::Chat(scope), &mut typing);
    }
}

/// What the screen shows, to draw it again only when that changes.
#[derive(Debug, Clone, PartialEq, Default)]
enum Content {
    #[default]
    Nothing,
    List {
        /// Who asks to be a contact.
        asking: Vec<String>,
        /// Each with what is new there.
        directs: Vec<(String, &'static str)>,
        more: usize,
        /// Those without a conversation, and what is known about them.
        contacts: Vec<(String, &'static str)>,
        /// Others in the tower, and what they are to the user.
        nearby: Vec<(String, &'static str)>,
        /// What came of writing to someone.
        note: String,
    },
    Chat {
        title: String,
        note: String,
        tower_voice: bool,
        talk: &'static str,
        version: u64,
    },
}

fn content(
    client: &Client,
    phone: &mut Phone,
    people: &Query<&Person, Without<Player>>,
) -> Content {
    let state = client.0.state.borrow();
    match &phone.view {
        View::Away => Content::Nothing,
        View::List => {
            let all = state.listed_directs();
            let more = all.len().saturating_sub(CONVERSATIONS_LISTED);
            let shown = &all[..all.len() - more];
            let directs = shown.iter().map(|(_, direct)| {
                let news = if !direct.talking.is_empty() {
                    "in a call"
                } else if direct.is_unread() {
                    "new"
                } else {
                    ""
                };
                (direct.name(), news)
            });
            let directs = directs.collect();
            let known = |handle: &str| all.iter().any(|(_, it)| it.people == [handle]);
            let friends = state.contacts.people.iter();
            let friends = friends.filter(|it| !known(&it.handle));
            let friends = friends.take(CONTACTS_LISTED);
            let contacts: Vec<_> = friends
                .map(|it| (it.handle.clone(), if it.online { "online" } else { "" }))
                .collect();
            // Only an account can be asked, not one of its agents.
            let strangers = people.iter().filter_map(|it| {
                let member = &it.member;
                let owner = member.handle.split('/').next()?;
                let relation = state.contacts.relation(&member.user);
                let is_one = !owner.is_empty()
                    && owner != state.handle
                    && matches!(relation, Relation::Stranger | Relation::Asked);
                let note = match relation {
                    Relation::Asked => "asked",
                    _ => "add contact",
                };
                is_one.then(|| (member.user, (owner.to_string(), note)))
            });
            let strangers: BTreeMap<_, _> = strangers.collect();
            let strangers = strangers.into_iter().take(NEARBY_LISTED);
            let asking = state.contacts.asking.iter().take(REQUESTS_LISTED);
            let problem = [Some(&phone.problem), state.contacts.problem.as_ref()];
            let mut problem = problem.into_iter().flatten().filter(|it| !it.is_empty());
            let note = match &phone.wanted {
                Some(_) => "Looking for them".into(),
                None => problem.next().cloned().unwrap_or_default(),
            };
            phone.listed = shown.iter().map(|(scope, _)| scope.to_string()).collect();
            phone.contacts = contacts.iter().map(|(handle, _)| handle.clone()).collect();
            phone.asking = asking.clone().map(|it| it.account).collect();
            let (accounts, nearby) = strangers.unzip();
            phone.nearby = accounts;
            Content::List {
                asking: asking.map(|it| it.handle.clone()).collect(),
                directs,
                more,
                contacts,
                nearby,
                note,
            }
        }
        View::Chat(scope) => {
            let shown = client.0.phone.borrow();
            let shown = shown.as_ref().filter(|it| it.channel == *scope);
            let direct = state.directs.get(scope);
            let ringing = direct.is_some_and(|it| !it.talking.is_empty());
            let in_call = shown.is_some_and(|it| it.in_voice);
            let online = shown.is_some_and(|it| it.is_online());
            Content::Chat {
                title: direct.map(|it| it.name()).unwrap_or_default(),
                tower_voice: state.in_voice && shown.is_some_and(|it| it.can_call() || it.in_voice),
                note: match shown {
                    Some(it) if !online => it.status.label().into(),
                    Some(it) if it.closed.is_some() => it.closed.clone().unwrap_or_default(),
                    Some(it) if in_call => format!("{} · {}", it.voice_summary(), it.privacy()),
                    Some(it) if ringing => format!("Call · {}", it.privacy()),
                    Some(it) => it.privacy().into(),
                    None => String::new(),
                },
                talk: match (in_call, ringing) {
                    (true, _) => "Hang up",
                    _ if !shown.is_some_and(|it| it.can_call()) => "",
                    (false, true) => "Join call",
                    (false, false) => "Call",
                },
                version: phone.version,
            }
        }
    }
}

fn show(
    mut commands: Commands,
    client: NonSend<Client>,
    mut phone: ResMut<Phone>,
    people: Query<&Person, Without<Player>>,
    screen: Single<Entity, With<Screen>>,
    (fonts, mut pictures): (Res<Fonts>, ResMut<Pictures>),
    mut shown: Local<(Vec<String>, Content)>,
) {
    let calls = {
        let phone = phone.bypass_change_detection();
        let state = client.0.state.borrow();
        let ringing = state.ringing.iter().filter(|_| phone.view != View::Away);
        let places = ringing.clone();
        phone.calls = places
            .map(|it| (it.server.clone(), it.scope.clone()))
            .collect();
        ringing.map(|it| it.title()).collect()
    };
    let now = content(&client, phone.bypass_change_detection(), &people);
    let now = (calls, now);
    if now == *shown {
        return;
    }
    let mut screen = commands.entity(*screen);
    screen.despawn_related::<Children>();
    screen.with_children(|screen| {
        for (index, title) in now.0.iter().enumerate() {
            call(screen, index, title, &fonts);
        }
        match &now.1 {
            Content::Nothing => {}
            Content::List {
                asking,
                directs,
                more,
                contacts,
                nearby,
                note,
            } => {
                heading(screen, "Private", note, None, &fonts);
                if !asking.is_empty() {
                    words(screen, "Would like to be your contact", MUTED, &fonts);
                }
                for (index, name) in asking.iter().enumerate() {
                    request(screen, index, name, &fonts);
                }
                for (index, (name, news)) in directs.iter().enumerate() {
                    let color = if news.is_empty() { MUTED } else { TEXT };
                    person(screen, Action::Direct(index), name, news, color, &fonts);
                }
                if *more > 0 {
                    words(screen, &format!("and {more} more"), MUTED, &fonts);
                }
                if !contacts.is_empty() {
                    words(screen, "Contacts", MUTED, &fonts);
                }
                for (index, (name, news)) in contacts.iter().enumerate() {
                    person(screen, Action::WriteTo(index), name, news, MUTED, &fonts);
                }
                if !nearby.is_empty() {
                    words(screen, "In the tower", MUTED, &fonts);
                }
                for (index, (name, news)) in nearby.iter().enumerate() {
                    person(screen, Action::Ask(index), name, news, MUTED, &fonts);
                }
                if directs.is_empty() && contacts.is_empty() {
                    let hint = "Only your contacts can write to you or call you, and you them.";
                    words(screen, hint, MUTED, &fonts);
                }
            }
            Content::Chat {
                title,
                note,
                tower_voice,
                talk,
                ..
            } => {
                heading(
                    screen,
                    title,
                    note,
                    (!talk.is_empty()).then_some(talk),
                    &fonts,
                );
                if *tower_voice {
                    words(
                        screen,
                        "Leave tower voice for a private call.",
                        SYSTEM,
                        &fonts,
                    );
                }
                let View::Chat(scope) = &phone.view else {
                    return;
                };
                let column = Node {
                    flex_direction: FlexDirection::Column,
                    // The latest are at the bottom, and older ones leave at the top.
                    justify_content: JustifyContent::FlexEnd,
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_height: px(0),
                    overflow: Overflow::clip(),
                    row_gap: px(3),
                    ..default()
                };
                screen.spawn(column).with_children(|column| {
                    pictures.turn_to(scope);
                    let mut previous: Option<&Entry> = None;
                    for entry in phone
                        .messages
                        .get(scope)
                        .into_iter()
                        .flat_map(|messages| messages.iter().rev().take(24).rev())
                    {
                        let continues = previous.is_some_and(|it| entry.continues(it));
                        previous = Some(entry);
                        match entry {
                            Entry::Notice(text) => words(column, text, MUTED, &fonts),
                            Entry::Message {
                                name, text, files, ..
                            } => {
                                if !continues {
                                    words(column, name, name_color(name), &fonts);
                                }
                                let text: String = text.chars().take(LETTERS_SHOWN).collect();
                                let color = if entry.is_missed_call() { SYSTEM } else { TEXT };
                                words(column, &text, color, &fonts);
                                for file in files {
                                    if let Some(picture) = pictures.of(file, &client) {
                                        let (width, height) = file.fit(PICTURE.0, PICTURE.1);
                                        let node = Node {
                                            width: px(width),
                                            height: px(height),
                                            flex_shrink: 0.0,
                                            ..default()
                                        };
                                        column.spawn((node, ImageNode::new(picture)));
                                    }
                                    let label = format!("{} ({})", file.name, file.describe());
                                    words(column, &label, SYSTEM, &fonts);
                                }
                            }
                        }
                    }
                });
            }
        }
    });
    *shown = now;
}

fn words(parent: &mut ChildSpawnerCommands, text: &str, color: Color, fonts: &Fonts) {
    if !text.is_empty() {
        let fixed = Node {
            flex_shrink: 0.0,
            ..default()
        };
        parent.spawn((
            fixed,
            Text::new(text),
            fonts.regular(14.0),
            TextColor(color),
        ));
    }
}

fn key(parent: &mut ChildSpawnerCommands, action: Action, label: &str, fonts: &Fonts) {
    let words = (Text::new(label), fonts.bold(14.0), TextColor(TEXT));
    parent.spawn(button(action)).with_child(words);
}

fn heading(
    parent: &mut ChildSpawnerCommands,
    title: &str,
    note: &str,
    talk: Option<&str>,
    fonts: &Fonts,
) {
    let row = Node {
        align_items: AlignItems::Center,
        column_gap: px(6),
        flex_shrink: 0.0,
        ..default()
    };
    parent.spawn(row).with_children(|row| {
        if talk.is_some() {
            key(row, Action::Back, "<", fonts);
        }
        let title_node = Node {
            flex_grow: 1.0,
            flex_basis: px(0),
            min_width: px(0),
            overflow: Overflow::clip(),
            ..default()
        };
        let words = (Text::new(title), fonts.bold(17.0), TextColor(TEXT));
        row.spawn(title_node).with_child(words);
        match talk {
            Some(label) => key(row, Action::Talk, label, fonts),
            None => key(row, Action::Back, "Close", fonts),
        }
    });
    words(parent, note, SYSTEM, fonts);
}

/// A call that rings, and the answers.
fn call(parent: &mut ChildSpawnerCommands, index: usize, title: &str, fonts: &Fonts) {
    let row = Node {
        column_gap: px(8),
        flex_shrink: 0.0,
        ..default()
    };
    words(parent, title, SYSTEM, fonts);
    parent.spawn(row).with_children(|row| {
        key(row, Action::Answer(index), "Answer", fonts);
        key(row, Action::Refuse(index), "Decline", fonts);
    });
}

/// Someone who asks to be a contact, and the answers.
fn request(parent: &mut ChildSpawnerCommands, index: usize, name: &str, fonts: &Fonts) {
    let row = Node {
        align_items: AlignItems::Center,
        column_gap: px(8),
        padding: UiRect::left(px(10)),
        flex_shrink: 0.0,
        ..default()
    };
    parent.spawn(row).with_children(|row| {
        show_face(row, name);
        let space = Node {
            flex_grow: 1.0,
            flex_basis: px(0),
            min_width: px(0),
            overflow: Overflow::clip(),
            ..default()
        };
        let words = (Text::new(name), fonts.regular(15.0), TextColor(TEXT));
        row.spawn(space).with_child(words);
        key(row, Action::Accept(index), "Accept", fonts);
        key(row, Action::Decline(index), "Decline", fonts);
    });
}

fn person(
    parent: &mut ChildSpawnerCommands,
    action: Action,
    name: &str,
    news: &str,
    color: Color,
    fonts: &Fonts,
) {
    let mut row = parent.spawn(button(action));
    row.entry::<Node>().and_modify(|mut node| {
        node.align_items = AlignItems::Center;
        node.column_gap = px(10);
        node.flex_shrink = 0.0;
    });
    row.with_children(|row| {
        show_face(row, name);
        let space = Node {
            flex_grow: 1.0,
            ..default()
        };
        row.spawn((
            space,
            Text::new(name),
            fonts.regular(15.0),
            TextColor(color),
        ));
        if !news.is_empty() {
            row.spawn((Text::new(news), fonts.regular(13.0), TextColor(SYSTEM)));
        }
    });
}
