//! Connects what the user does on the page to an engine, and shows the result.

use std::cell::RefCell;
use std::rc::Rc;

use beamspeak_browser::{
    Capture, Config, Engine, Notices, Ringer, SignIn, Standing, accept_files, gave_up,
    is_attentive, last_room, leave, load_alias, load_identity, look_up, on_attention, on_seen,
    pick_files, read_file, returned, save_alias, save_last_room, window,
};
use beamspeak_core::{
    Allowed, Attachment, Client, ContactAction, Identity, Sound, Status, TICK, Talk, hex,
    is_direct, parse_hex, parse_server,
};
use beamspeak_tower::{CHANNEL, LAYOUT, Layout};
use gloo_timers::callback::{Interval, Timeout};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::spawn_local;
use web_sys::{
    Element, Event, File, HtmlDialogElement, HtmlElement, HtmlInputElement, KeyboardEvent,
};

use crate::actions::{self, Action};
use crate::dom::{get, listen, set_text};
use crate::files::{self, Use};
use crate::notices;
use crate::page::{self, Page, View};
use crate::{mention, menu, shares};
use beamspeak_browser::captions;

/// How long to wait in milliseconds for a server to say what it wants, before
/// showing the first page without that.
const PATIENCE: u32 = 2000;

struct App {
    identity: Identity,
    page: Page,
    /// Present while connected or trying to be.
    engine: Option<Engine>,
    /// Whether connecting includes signing in, because the user just asked for it.
    sign_in: bool,
    /// Avoid rewriting storage on every tick or undoing Leave in another tab.
    remembered: Option<String>,
    /// How the user stands with the server at this URL.
    standing: Option<(String, Standing)>,
    ringer: Ringer,
    notices: Notices,
}

#[derive(Clone)]
struct Handle(Rc<RefCell<App>>);

pub fn start() -> Result<(), String> {
    let explicit = window()
        .location()
        .hash()
        .is_ok_and(|hash| !hash.is_empty());
    let app = Handle(Rc::new(RefCell::new(App {
        identity: load_identity()?,
        page: Page::new(&load_alias()),
        engine: None,
        sign_in: false,
        remembered: None,
        standing: None,
        ringer: Ringer::default(),
        notices: Notices::default(),
    })));
    app.listen();
    notices::offer();
    let opener = app.clone();
    let open = move |server: &str, scope: &str| opener.go_to(server, scope);
    app.0.borrow_mut().notices.on_open(open);
    if let Some(sign_in) = returned() {
        page::restore_form();
        app.connect(Some(sign_in), None);
    } else if page::asked_for().is_some() {
        app.connect(None, None);
        page::forget_asked_for();
    } else if !gave_up()
        && !explicit
        && let Some((server, channel)) = last_room()
    {
        get::<HtmlInputElement>("server").set_value(&server);
        get::<HtmlInputElement>("direct").set_checked(false);
        app.connect(None, Some(channel));
    } else {
        page::show_recent();
        page::show_destination(None);
        app.look_up();
        Timeout::new(PATIENCE, page::begin).forget();
    }
    let refresh = move || app.0.borrow_mut().refresh();
    Interval::new(TICK.as_millis() as u32, refresh).forget();
    Ok(())
}

impl Handle {
    /// Follows whether the user looks at the page.
    fn attend(&self) {
        let app = self.clone();
        on_attention(move || app.update(|client| client.set_attentive(is_attentive())));
    }

    fn listen(&self) {
        self.attend();
        let on_submit = |id, action: fn(&Self)| {
            let app = self.clone();
            page::on_submit(id, move || action(&app));
        };
        on_submit("connect", |app| app.connect(None, None));
        on_submit("new-channel", Self::enter_channel);
        on_submit("create-channel", |app| {
            let name = page::value("created-name");
            let Some(name) = channel_name(&name) else {
                return;
            };
            let private = get::<HtmlInputElement>("created-private").checked();
            app.update(|client| client.create_channel(name, private));
        });
        on_submit("new-direct", |app| {
            let people = page::take("person");
            let people = people
                .split([' ', ','])
                .map(String::from)
                .collect::<Vec<_>>();
            app.write_to(&people);
        });
        on_submit("composer", Self::say);
        on_submit("redeem", |app| {
            let invite = page::take("invite-link");
            app.update(|client| client.use_invite(&invite));
        });
        on_submit("add-server", |app| {
            let (name, server) = (page::value("new-name"), page::value("new-server"));
            if app.change_servers(|layout, _| layout.add(&name, &server)) {
                page::take("new-name");
                page::take("new-server");
            }
        });

        let on = |id, event, action: fn(&Self)| {
            let app = self.clone();
            listen(id, event, move |_: Event| action(&app));
        };
        on("visit", "click", |_| {
            save_alias(&page::alias());
            page::visit_tower(false);
        });
        on("visit-3d", "click", |_| page::visit_tower(true));
        on("server", "input", |app| app.0.borrow().show_destination());
        // Not while they are typing, as this contacts the server.
        on("server", "change", Self::look_up);
        // Or nobody sees what is wrong.
        on("server", "invalid", |_| page::show_options());
        on("leave", "click", Self::leave);
        on("sign-in", "click", |app| {
            if let Some(engine) = &app.0.borrow().engine {
                sign_in(engine);
            }
        });
        on_submit("new-invite", |app| {
            let channel = app.0.borrow().page.managed_channel();
            let (people, history) = page::take_invited();
            app.update(|client| client.create_invite(people, &channel, history));
        });
        on("cancel", "click", |app| {
            let code = app.0.borrow().page.invite_code();
            app.update(|client| client.cancel_invite(&code));
        });
        on("dismiss", "click", |app| app.update(Client::dismiss_invite));
        on("copy", "click", |_| page::copy_invite());
        on("members", "click", |app| app.turn_to(View::Members));
        on("close-members", "click", |app| app.turn_to(View::Chat));
        on("manage-servers", "click", |app| app.turn_to(View::Servers));
        on("close-servers", "click", |app| app.turn_to(View::Chat));
        on("home", "click", |app| app.turn_to(View::Contacts));
        on("access", "click", |app| app.turn_to(View::Channel));
        on("close-channel", "click", |app| {
            if app.0.borrow().page.is_private() {
                return app.update(Client::close_direct);
            }
            app.update(|client| client.join(""));
        });
        on("accept", "click", |app| app.update(Client::accept_invite));
        on("decline", "click", Self::decline);
        app_contacts(self);
        let app = self.clone();
        menu::on_choose("entry", move |choice| {
            let private = choice == "private";
            let was_private = app.0.borrow().page.rules().is_some_and(|it| it.0);
            let channel = app.0.borrow().page.managed_channel();
            let question = format!(
                "Open #{channel} to every member? They can then read everything that it has kept."
            );
            if private || !was_private || window().confirm_with_message(&question).unwrap_or(false)
            {
                app.change_rules(|rules| rules.0 = private);
            } else {
                menu::choose("entry", "private");
            }
        });
        let app = self.clone();
        menu::on_choose("inviting", move |choice| {
            app.change_rules(|rules| rules.1 = page::chosen_inviting(&choice, &rules.1));
        });
        let app = self.clone();
        listen("roster-lists", "change", move |event: Event| {
            let target = event.target().map(|it| it.unchecked_into::<Element>());
            let user = target.and_then(|it| it.get_attribute("data-inviter"));
            if let Some(user) = user.and_then(|it| parse_hex(&it)?.try_into().ok()) {
                app.change_rules(|rules| page::toggle_inviter(&mut rules.1, user));
            }
        });
        on("give-up", "click", |app| {
            let channel = app.0.borrow().page.managed_channel();
            let question =
                format!("Give up your access to #{channel}? You would need a new invite.");
            if window().confirm_with_message(&question).unwrap_or(false) {
                app.update(|client| client.revoke(&channel, None));
                app.turn_to(View::Chat);
            }
        });
        on("delete-channel", "click", |app| {
            let channel = app.0.borrow().page.managed_channel();
            let question = format!(
                "Delete #{channel}, with every message and all access to it, for everyone?"
            );
            if window().confirm_with_message(&question).unwrap_or(false) {
                app.update(|client| client.remove_channel(&channel));
                app.turn_to(View::Chat);
            }
        });
        on("voice", "click", Self::toggle_voice);
        on("share", "click", |app| app.share(Capture::screen()));
        on("camera", "click", |app| app.share(Capture::camera()));
        let app = self.clone();
        listen("shares", "click", move |event: Event| {
            let target = event.target().map(|it| it.unchecked_into::<Element>());
            match target.as_ref().and_then(shares::use_of) {
                Some(shares::Use::Enlarge(number)) => app.update(|client| client.enlarge(number)),
                Some(shares::Use::Leave(number)) => app.update(|client| client.watch(number, None)),
                Some(shares::Use::Fill(number)) => shares::fill(number),
                Some(shares::Use::End(place)) => app.update(|client| client.stop_share(place)),
                None => {}
            }
        });
        on("talk-here", "click", |app| {
            app.update(|client| client.set_voice(true))
        });
        on("return", "click", |app| {
            let place = app.0.borrow().page.talking_at();
            if let Some((server, channel)) = place {
                app.go_to(&server, &channel);
            }
        });
        on("silence", "click", |app| {
            let silenced = app.0.borrow().page.silenced();
            if let Some((scope, is_silent)) = silenced {
                app.update(|client| client.silence(&scope, !is_silent));
            }
        });
        on("mute", "click", Self::toggle_mute);
        on("caption-mic", "click", |app| {
            if let Some(engine) = &app.0.borrow().engine {
                captions::toggle(engine);
            }
        });
        on("call", "click", Self::toggle_call);
        let app = self.clone();
        menu::on_choose("microphone", move |id| {
            menu::choose("microphone", &id);
            if let Some(engine) = &app.0.borrow().engine {
                captions::stop(engine);
                engine.choose_microphone(id);
            }
        });
        let app = self.clone();
        menu::on_choose("keep", move |choice| {
            let limit = app.0.borrow().page.chosen_limit(&choice);
            if let Some(limit) = limit {
                // As the user saw it: it must never affect another place.
                let private = app.0.borrow().page.is_private();
                app.update(|client| match private {
                    true => client.set_direct_keep(limit),
                    false => client.set_keep(limit),
                });
            }
        });
        on("text", "input", |app| {
            let app = app.0.borrow();
            app.page.check_message();
            app.page.offer_mentions();
        });
        // The caret may be elsewhere now.
        on("text", "click", |_| mention::hide());
        on("text", "blur", |_| mention::hide());
        let app = self.clone();
        actions::on_choose(move |action| app.act(action));
        let app = self.clone();
        listen("mentions", "mousedown", move |event: Event| {
            // The message keeps the focus.
            event.prevent_default();
            let target = event.target().map(|it| it.unchecked_into::<Element>());
            let option = target.and_then(|it| it.closest("li").ok()?);
            if option.is_some() {
                mention::complete(option.as_ref());
                app.0.borrow().page.check_message();
            }
        });
        on("latest", "click", |app| {
            app.0.borrow().page.scroll_to_latest();
        });

        for id in ["voice", "mute", "call", "attach", "send", "latest"] {
            // Whoever is typing can go on.
            listen(id, "mousedown", |event: Event| event.prevent_default());
        }

        let on_button = |id, action: fn(&Self, &Element)| {
            let app = self.clone();
            listen(id, "click", move |event: Event| {
                let target = event.target().map(|target| target.unchecked_into());
                if let Some(button) = target.and_then(|it: Element| it.closest("button").ok()?) {
                    action(&app, &button);
                }
            });
        };
        on_button("channels", |app, button| {
            app.join(&button.get_attribute("data-channel").unwrap_or_default());
        });
        on_button("strip", |app, button| {
            let server = button.get_attribute("data-server").unwrap_or_default();
            app.show(&server, "");
        });
        on_button("directs", |app, button| {
            app.show_direct(&button.get_attribute("data-scope").unwrap_or_default());
        });
        on_button("people", |app, button| {
            if button.has_attribute("data-user") {
                return app.0.borrow_mut().page.offer_actions(button);
            }
            app.write_to(&[button.get_attribute("data-handle").unwrap_or_default()]);
        });
        on_button("logs", |app, button| {
            if let Some(usage) = files::use_of(button) {
                let file = app.0.borrow().page.file_of(button);
                return file.into_iter().for_each(|it| app.use_file(&it, usage));
            }
            if button.class_list().contains("more") {
                return app.0.borrow_mut().page.offer_actions(button);
            }
            app.update(|client| match client.phone() {
                Some(_) => client.load_earlier_direct(),
                None => client.load_earlier(),
            });
        });
        on_button("calls", |app, button| {
            let get = |name| button.get_attribute(name).unwrap_or_default();
            let (server, scope) = (get("data-server"), get("data-scope"));
            if get("data-action") == "Decline" {
                return app.update(|client| client.decline(&server, &scope));
            }
            app.turn_to(View::Chat);
            app.update(|client| client.answer(&server, &scope));
            page::focus("text");
        });
        on_button("server-list", Self::manage_server);
        self.listen_files();
        on_button("roster-lists", |app, button| {
            if let Some(link) = button.get_attribute("data-link") {
                if page::copy(&link) {
                    set_text(button, "Copied");
                }
                return;
            }
            if let Some(code) = button.get_attribute("data-code") {
                app.update(|client| client.cancel_invite(&code));
                return page::focus("roster");
            }
            let name = button.get_attribute("data-name").unwrap_or_default();
            let channel = app.0.borrow().page.managed_channel();
            let place = match &*channel {
                "" => "this server".into(),
                channel => format!("#{channel}"),
            };
            let question = format!("Remove {name} from {place}? They would need a new invite.");
            let user = button.get_attribute("data-user").unwrap_or_default();
            if let Some(user) = parse_hex(&user).and_then(|user| user.try_into().ok())
                && window().confirm_with_message(&question).unwrap_or(false)
            {
                app.update(|client| match &*channel {
                    "" => client.remove_member(user),
                    channel => client.revoke(channel, Some(user)),
                });
                page::focus("roster");
            }
        });
        let app = self.clone();
        listen("text", "keydown", move |event: KeyboardEvent| {
            // While composing, keys are for the input method.
            if event.is_composing() {
                return;
            }
            let key = event.key();
            if mention::is_open() {
                match &*key {
                    "ArrowDown" | "ArrowUp" => mention::turn(key == "ArrowDown"),
                    "Enter" | "Tab" if !event.shift_key() => {
                        mention::complete(None);
                        app.0.borrow().page.check_message();
                    }
                    "Escape" => mention::hide(),
                    "ArrowLeft" | "ArrowRight" | "Home" | "End" => return mention::hide(),
                    _ => return,
                }
                return event.prevent_default();
            }
            if key == "Enter" && !event.shift_key() {
                event.prevent_default();
                app.say();
            }
        });
        let app = self.clone();
        // The same keys as in the other clients.
        listen("page", "keydown", move |event: KeyboardEvent| {
            let action = match event.key().as_str() {
                "F2" => Self::toggle_voice,
                "F3" => Self::toggle_mute,
                _ => return,
            };
            if app.0.borrow().engine.is_none() {
                return;
            }
            event.prevent_default();
            if !event.repeat() {
                action(&app);
            }
        });
    }

    fn connect(&self, sign_in: Option<SignIn>, resume: Option<String>) {
        let url = page::value("server");
        let mut app = self.0.borrow_mut();
        // The name of an account takes the place of whatever was chosen before.
        let named = sign_in.is_some()
            || matches!(app.standing(), Some(Standing::SignedIn(name)) if !name.is_empty());
        let alias = if named { String::new() } else { page::alias() };
        save_alias(&alias);
        if let (None, None, Some(Standing::SignedOut(accounts))) =
            (&resume, &sign_in, app.standing())
        {
            page::save_form();
            let key = hex(&app.identity.public_key());
            return leave(accounts, &key, &alias, parse_server(&url).1.is_some());
        }
        // Whoever comes back without success should not be sent there again.
        app.sign_in = sign_in.is_none() && resume.is_none();
        app.remembered = None;
        let started = Engine::start(Config {
            url: url.clone(),
            identity: app.identity.clone(),
            sign_in,
            alias,
            direct_voice: get::<HtmlInputElement>("direct").checked(),
            hearing: None,
        });
        match started {
            Ok(engine) => {
                app.page.open(&parse_server(&url).0);
                engine.choose_microphone(menu::value("microphone"));
                engine.update(|client| {
                    client.set_attentive(is_attentive());
                    if let Some(channel) = resume.filter(|name| !name.is_empty()) {
                        client.join(&channel);
                    }
                });
                let (mut changes, handle) = (engine.state.clone(), self.clone());
                app.engine = Some(engine);
                app.refresh();
                // Timers can be a minute late in the background, too late for a call.
                spawn_local(async move {
                    while changes.changed().await.is_ok() {
                        handle.0.borrow_mut().refresh();
                    }
                });
            }
            Err(err) => app.page.close(&format!("Cannot connect: {err}")),
        }
    }

    fn leave(&self) {
        let mut app = self.0.borrow_mut();
        save_last_room(None);
        if let Some(engine) = &app.engine {
            captions::stop(engine);
        }
        app.engine = None;
        app.ringer.play(None);
        app.notices.close_all();
        app.page.close("");
        page::show_recent();
        page::show_options();
        page::focus("server");
        shares::clear();
        files::clear();
        drop(app);
        self.look_up();
    }

    /// Leaves the invite to a channel aside, and the server too if there was
    /// nothing else to do there.
    fn decline(&self) {
        self.update(Client::decline_invite);
        let app = self.0.borrow();
        let (admitted, home) = (app.page.is_admitted(), app.page.home());
        let at_home = app.page.server() == home;
        drop(app);
        match (admitted, at_home) {
            (true, _) => {}
            (false, true) => self.leave(),
            (false, false) => self.show(&home, ""),
        }
    }

    /// Finds out what to ask on the first page.
    fn look_up(&self) {
        let app = self.clone();
        let url = parse_server(&page::value("server")).0;
        spawn_local(async move {
            let key = app.0.borrow().identity.public_key();
            let standing = look_up(&url, &key).await;
            app.0.borrow_mut().standing = standing.map(|it| (url, it));
            app.0.borrow().show_destination();
            page::begin();
        });
    }

    fn enter_channel(&self) {
        let name = page::take("channel");
        if let Some(name) = channel_name(&name) {
            self.0.borrow_mut().page.list_channel(name);
            self.join(name);
        }
    }

    fn join(&self, channel: &str) {
        self.turn_to(View::Chat);
        self.update(|client| {
            client.close_direct();
            client.join(channel);
        });
        page::focus("text");
    }

    /// Goes to the private conversation with this scope.
    fn show_direct(&self, scope: &str) {
        self.turn_to(View::Chat);
        self.update(|client| client.show_direct(scope));
        page::focus("text");
    }

    /// Goes to the private conversation with these people, once the server has
    /// found them.
    fn write_to(&self, people: &[String]) {
        self.turn_to(View::Chat);
        self.update(|client| {
            // The channel is where it says if there is no such person.
            client.close_direct();
            client.open_direct(people);
        });
        page::focus("text");
    }

    /// Goes to a channel of the server at this URL.
    fn show(&self, server: &str, channel: &str) {
        self.turn_to(View::Chat);
        self.update(|client| client.show(server, channel));
        page::focus("text");
    }

    /// Goes to a channel or private conversation, or to the user's contacts.
    fn go_to(&self, server: &str, scope: &str) {
        if scope.is_empty() {
            return self.turn_to(View::Contacts);
        }
        if !is_direct(scope) {
            return self.show(server, scope);
        }
        if server != self.0.borrow().page.server() {
            self.show(server, "");
        }
        self.show_direct(scope);
    }

    fn turn_to(&self, view: View) {
        if self.0.borrow().page.view() != view {
            self.0.borrow_mut().page.turn_to(view);
            let channel = self.0.borrow().page.managed_channel();
            self.update(|client| {
                client.dismiss_invite();
                client.search_people("");
                client.watch_members(matches!(view, View::Members | View::Channel));
                client.watch_channel(Some(&*channel).filter(|it| !it.is_empty()));
            });
        }
    }

    /// Changes who may enter the channel in view, or who can invite others.
    fn change_rules(&self, change: impl FnOnce(&mut page::Rules)) {
        let app = self.0.borrow();
        let (channel, rules) = (app.page.managed_channel(), app.page.rules());
        drop(app);
        let Some(mut rules) = rules else {
            return;
        };
        change(&mut rules);
        let (private, inviting) = rules;
        self.update(|client| match &*channel {
            "" => client.set_inviting(&inviting),
            channel => client.set_channel(channel, private, &inviting),
        });
    }

    /// Changes which servers there are to choose from. They appear once the
    /// home server agrees. Returns whether this can work.
    fn change_servers(
        &self,
        change: impl FnOnce(&mut Layout, &str) -> beamspeak_tower::Result<()>,
    ) -> bool {
        let changed = self.0.borrow().page.changed_layout(change);
        if let Some(layout) = &changed {
            let value = layout.to_json();
            self.update(|client| client.set_object(CHANNEL, LAYOUT, value));
        }
        changed.is_some()
    }

    fn manage_server(&self, button: &Element) {
        let get = |name| button.get_attribute(name).unwrap_or_default();
        let (url, name) = (get("data-server"), get("data-name"));
        match get("data-action").as_str() {
            "rename" => {
                let answer = window().prompt_with_message_and_default("Name of the server", &name);
                if let Ok(Some(name)) = answer {
                    self.change_servers(|layout, _| layout.rename(&url, &name));
                }
            }
            "remove" => {
                let question =
                    format!("Remove {name} from the list? Everyone who is there leaves it.");
                if window().confirm_with_message(&question).unwrap_or(false) {
                    self.change_servers(|layout, _| layout.remove(&url));
                }
            }
            action => {
                self.change_servers(|layout, home| {
                    layout.shift(&url, home, action == "later");
                    Ok(())
                });
            }
        }
        page::focus("servers");
    }

    /// Does what the user chose for the matter at hand, if they stand by it.
    fn act(&self, action: Action) {
        let matter = self.0.borrow().page.matter();
        let Some(page::Matter {
            channel,
            name,
            user,
            number,
            text,
            files,
        }) = matter
        else {
            return;
        };
        let sure = |question: &str| window().confirm_with_message(question).unwrap_or(false);
        let contact = |action| self.update(|client| client.contact(action));
        match action {
            Action::Copy => drop(page::copy(&text)),
            Action::Save => files.iter().for_each(|it| self.use_file(it, Use::Save)),
            Action::Write => {
                let handle = self.0.borrow().page.contact_handle(&user);
                self.write_to(&[handle]);
            }
            Action::Ask | Action::Accept => contact(ContactAction::Ask(user)),
            Action::Withdraw => contact(ContactAction::Remove(user)),
            Action::Remove => {
                let question = format!(
                    "Remove {name} from your contacts? You can no longer write to or call each \
                     other, on any server. Both of you keep what was written."
                );
                if sure(&question) {
                    contact(ContactAction::Remove(user));
                }
            }
            Action::Report => {
                let what = if number == 0 && text.is_empty() && files.is_empty() {
                    "your report"
                } else {
                    "your report and this message"
                };
                let question = format!(
                    "Report {name}? The server and its owners will see {what}, including your name. \
                     They can answer only if they are your contacts.\n\nWhat is wrong? (optional)"
                );
                if let Ok(Some(reason)) = window().prompt_with_message(&question) {
                    let said = (&*text, &*files);
                    self.update(|client| client.report(&channel, user, number, said, &reason));
                }
            }
            Action::Block => {
                let question = format!(
                    "Block {name}? You will not see or hear them or their agents any more, and they \
                     stop being a contact. They are not told, and can still follow what you say in \
                     channels."
                );
                if sure(&question) {
                    self.update(|client| client.block(user, &name, true));
                }
            }
            Action::Unblock => self.update(|client| client.block(user, &name, false)),
            Action::Delete => {
                if sure("Delete this message for everyone?") {
                    self.update(|client| client.erase(&channel, number));
                }
            }
        }
    }

    fn say(&self) {
        // As the user saw it: private words must never get into a channel.
        let private = self.0.borrow().page.is_private();
        let channel = self.0.borrow().page.channel();
        let message = self.0.borrow_mut().page.take_message();
        if let Some((text, files)) = message {
            self.update(|client| match private {
                _ if !files.is_empty() => client.send_files(&channel, &text, files),
                true => client.say_direct(&text),
                false => client.say(&text),
            });
        }
    }

    fn listen_files(&self) {
        let app = self.clone();
        let take = move |files: Vec<File>| app.attach(files);
        accept_files(take.clone());
        listen("attach", "click", move |_: Event| pick_files(take.clone()));
        let app = self.clone();
        on_seen(move |picture| {
            let file = app.0.borrow().page.file_of(&picture);
            // It is only watched until it is there.
            if let Some(file) = file.filter(|_| picture.has_attribute("data-glimpse"))
                && let Some(glimpse) = file.glimpse()
            {
                app.update(|client| client.load_file(&file, glimpse));
            }
        });
        let on_item = |id, action: fn(&Self, u64)| {
            let app = self.clone();
            listen(id, "click", move |event: Event| {
                let target = event.target().map(|it| it.unchecked_into::<Element>());
                let button = target.and_then(|it| it.closest("button").ok()?);
                let item = button.and_then(|it| it.closest("[data-id]").ok()?);
                let item = item.and_then(|it| it.get_attribute("data-id")?.parse().ok());
                item.into_iter().for_each(|item| action(&app, item));
            });
        };
        on_item("attached", |app, id| {
            app.0.borrow_mut().page.attached.remove(id as u32);
            app.0.borrow().page.check_message();
            page::focus("text");
        });
        on_item("sending", |app, id| {
            let channel = app.0.borrow().page.channel();
            app.update(|client| client.cancel_sending(&channel, id));
            page::focus("text");
        });
        let app = self.clone();
        listen("viewer", "click", move |event: Event| {
            let target = event.target().map(|it| it.unchecked_into::<Element>());
            let button = target.and_then(|it| it.closest("button").ok()?);
            match button.as_ref().and_then(files::use_of) {
                Some(usage) => {
                    let file = files::viewed();
                    file.into_iter().for_each(|it| app.use_file(&it, usage));
                }
                // Anywhere else closes it.
                None => get::<HtmlDialogElement>("viewer").close(),
            }
        });
        let on_rule = |id, change: fn(&mut beamspeak_core::Rules, &str)| {
            let app = self.clone();
            menu::on_choose(id, move |choice| {
                app.update(|client| {
                    if let Some(mut rules) = client.state().rules {
                        change(&mut rules, &choice);
                        client.set_rules(rules);
                    }
                });
            });
        };
        fn allowed(choice: &str) -> Allowed {
            let mut choices = Allowed::CHOICES.into_iter();
            choices.find(|it| it.label() == choice).unwrap_or_default()
        }
        on_rule("files", |rules, it| rules.files = allowed(it));
        on_rule("sharing", |rules, it| rules.sharing = allowed(it));
        on_rule("space", |rules, it| {
            rules.file_space = it.parse().unwrap_or(rules.file_space);
        });
    }

    fn use_file(&self, file: &Attachment, usage: Use) {
        if files::want(file, usage) {
            self.update(|client| client.load_file(file, &file.content));
        }
    }

    /// Adds these to the message that the user is writing.
    fn attach(&self, files: Vec<File>) {
        if !self.0.borrow().page.is_writing() {
            return;
        }
        page::attach_problem("");
        for file in files {
            let added = self
                .0
                .borrow_mut()
                .page
                .attach(&file.name(), file.size() as u64);
            let Some(id) = added else {
                continue;
            };
            let app = self.clone();
            spawn_local(async move {
                let read = read_file(&file).await;
                let page = &mut app.0.borrow_mut().page;
                match read {
                    Ok(content) => page.attached.put(id, content),
                    Err(why) => {
                        page.attached.remove(id);
                        page::attach_problem(&format!("{} {why}", file.name()));
                    }
                }
                page.check_message();
            });
        }
        page::focus("text");
    }

    fn toggle_voice(&self) {
        self.update(|client| {
            let in_voice = !client.voice().in_voice && client.state().is_online();
            if in_voice && client.phone().is_some() {
                client.set_call(true);
            } else {
                client.set_voice(in_voice);
            }
        });
    }

    /// Shows others what the user is about to choose.
    fn share(&self, choice: impl Future<Output = Result<Capture, String>> + 'static) {
        page::share_problem("");
        let app = self.clone();
        let place = move || {
            let app = app.0.borrow();
            let voice = app.engine.as_ref().map(|it| it.voice.borrow());
            voice.and_then(|it| it.voice_place())
        };
        let before = place();
        let app = self.clone();
        spawn_local(async move {
            match choice.await {
                // Those who are there now may be others.
                Ok(_) if place() != before => {
                    page::share_problem("Nothing is shared, as you went elsewhere.");
                }
                Ok(capture) => {
                    let remote = app.0.borrow().engine.as_ref().map(Engine::remote);
                    if let Some(remote) = remote {
                        remote.share(capture);
                    }
                }
                Err(why) if why.is_empty() => {}
                Err(why) => page::share_problem(&format!("Nothing is shared. {why}")),
            }
        });
    }

    /// Joins voice in the private conversation in view, or leaves it.
    fn toggle_call(&self) {
        self.update(|client| {
            let there = client.phone().is_some_and(|phone| phone.in_voice);
            client.set_call(!there);
        });
    }

    fn toggle_mute(&self) {
        self.update(|client| {
            if client.voice().in_voice {
                client.set_muted(!client.voice().muted);
            }
        });
    }

    fn update(&self, change: impl FnOnce(&mut Client)) {
        let mut app = self.0.borrow_mut();
        if let Some(engine) = &app.engine {
            engine.update(change);
            app.refresh();
        }
    }
}

fn channel_name(input: &str) -> Option<&str> {
    let name = input.trim().trim_start_matches('#').trim();
    let code = name.strip_prefix("ch-").unwrap_or(name);
    if input.contains("#invite=")
        || name.starts_with("invite=")
        || (code.len() == 32 && code.bytes().all(|c| c.is_ascii_hexdigit()))
    {
        let _ = window().alert_with_message("Use the invite field for an invite link or code.");
        return None;
    }
    (!name.is_empty()).then_some(name)
}

/// The page with the user's contacts.
fn app_contacts(handle: &Handle) {
    let on = |id, action: fn(&Handle)| {
        let app = handle.clone();
        listen(id, "click", move |_: Event| action(&app));
    };
    let act = |id, action: ContactAction| {
        let app = handle.clone();
        listen(id, "click", move |_: Event| {
            app.update(|client| client.contact(action.clone()));
        });
    };
    act("ask-owner", ContactAction::AskInvited);
    act("dismiss-owner", ContactAction::Dismiss);
    act("show-link", ContactAction::Link(true));
    let sure = |id, question: &'static str, renew: bool| {
        let app = handle.clone();
        listen(id, "click", move |_: Event| {
            if window().confirm_with_message(question).unwrap_or(false) {
                app.update(|client| client.contact(ContactAction::Link(renew)));
            }
        });
    };
    sure(
        "new-link",
        "Replace your contact link? The old one stops working.",
        true,
    );
    sure(
        "end-link",
        "Turn off your contact link? It stops working.",
        false,
    );
    on("copy-mine", |_| {
        if page::copy(&page::value("my-link")) {
            set_text(&get("copy-mine"), "Copied");
        }
    });
    let app = handle.clone();
    page::on_submit("look-up", move || {
        let link = page::take("their-link");
        app.update(|client| client.contact(ContactAction::Look(link)));
    });
    let app = handle.clone();
    page::on_submit("search", move || {
        let name = page::value("wanted");
        app.update(|client| client.search_people(name.trim_start_matches('@')));
    });
    let on_change = |id: &'static str, change: fn(&mut Client, bool)| {
        let app = handle.clone();
        listen(id, "change", move |_: Event| {
            let on = get::<HtmlInputElement>(id).checked();
            app.update(|client| change(client, on));
        });
    };
    on_change("share-status", |client, on| {
        client.contact(ContactAction::ShareStatus(on));
    });
    on_change("discoverable", Client::set_discoverable);
    for id in ["contact-lists", "found"] {
        let app = handle.clone();
        listen(id, "click", move |event: Event| {
            let target = event.target().map(|it| it.unchecked_into::<Element>());
            let Some(button) = target.and_then(|it| it.closest("button").ok()?) else {
                return;
            };
            if button.class_list().contains("more") {
                return app.0.borrow_mut().page.offer_actions(&button);
            }
            if let Some(handle) = button.get_attribute("data-handle") {
                return app.write_to(&[handle]);
            }
            let user = button.get_attribute("data-user");
            let Some(user) = user.and_then(|it| parse_hex(&it)?.try_into().ok()) else {
                return;
            };
            let name = button.get_attribute("data-name").unwrap_or_default();
            app.update(
                |client| match button.get_attribute("data-action").as_deref() {
                    Some("ask") => client.contact(ContactAction::Ask(user)),
                    Some("decline") => client.contact(ContactAction::Decline(user)),
                    Some("remove") => client.contact(ContactAction::Remove(user)),
                    Some("unblock") => client.block(user, &name, false),
                    _ => {}
                },
            );
            let _ = get::<HtmlElement>("contacts").focus();
        });
    }
}

/// Leaves for the page where the user signs in.
fn sign_in(engine: &Engine) {
    page::save_form();
    engine.sign_in();
}

impl App {
    /// How the user stands with the server that they entered, if that is known.
    fn standing(&self) -> Option<&Standing> {
        let (url, standing) = self.standing.as_ref()?;
        (*url == parse_server(&page::value("server")).0).then_some(standing)
    }

    fn show_destination(&self) {
        page::show_destination(self.standing());
    }

    /// Shows what has changed.
    fn refresh(&mut self) {
        let Some(engine) = &mut self.engine else {
            return;
        };
        while let Ok(object) = engine.objects.try_recv() {
            if (&*object.scope, &*object.name) == (CHANNEL, LAYOUT)
                && let Ok(layout) = Layout::parse(&object.value)
            {
                let urls = layout.urls();
                self.page.set_layout(layout, object.writable);
                engine.update(|client| client.keep_open(&urls));
            }
        }
        while let Ok(talk) = engine.chat.try_recv() {
            match talk {
                Talk::Chat(chat) => self.page.add_chat(chat),
                Talk::Erase(erase) => self.page.erase(&erase),
                Talk::Alert(alert) => self.notices.alert(&alert),
                Talk::Calm(tag) => self.notices.close(&tag),
                Talk::File(loaded) => files::loaded(&loaded),
            }
        }
        let has_pictures = engine.pictures.has_changed().unwrap_or(false);
        if has_pictures || engine.voice.has_changed().unwrap_or(false) {
            shares::show(&engine.voice.borrow(), &engine.pictures.borrow_and_update());
        }
        // Fails only without an engine.
        let changed = engine.state.has_changed().unwrap_or(false)
            || engine.voice.has_changed().unwrap_or(false)
            || engine.phone.has_changed().unwrap_or(false);
        if changed || self.page.is_blank() {
            let state = engine.state.borrow_and_update().clone();
            let phone = engine.phone.borrow_and_update().clone();
            let captions_available = captions::available(engine);
            let voice = engine.voice.borrow_and_update();
            self.page.show(&state, &voice, phone.as_ref());
            self.ringer.play(Sound::of(&voice));
            let is_attentive = is_attentive();
            self.notices.follow_calls(&voice.ringing, is_attentive);
            let button = get::<web_sys::HtmlButtonElement>("caption-mic");
            button.set_hidden(!captions_available);
            button.set_text_content(Some(if voice.caption_problem.is_some() {
                "Local captions unavailable · Turn off"
            } else if voice.captioning {
                "Stop captioning"
            } else {
                "Caption my default mic"
            }));
            let _ = button.set_attribute(
                "aria-pressed",
                if voice.captioning { "true" } else { "false" },
            );
            drop(voice);
            if state.home_denied {
                if last_room().is_some_and(|(url, _)| url == self.page.home()) {
                    save_last_room(None);
                }
                self.remembered = None;
            } else if state.server == self.page.home() {
                match &state.status {
                    Status::Online
                        if !state.is_guest && state.preview.is_none() && state.channels_ready =>
                    {
                        if self.remembered.is_none() {
                            page::remember_server(&state.server);
                            get::<HtmlInputElement>("server").set_value(&state.server);
                        }
                        if self.remembered.as_ref() != Some(&state.channel) {
                            save_last_room(Some((&state.server, &state.channel)));
                            self.remembered = Some(state.channel.clone());
                        }
                    }
                    Status::SignIn(_) | Status::Refused(_) | Status::Online
                        if state.is_guest || !state.is_online() =>
                    {
                        if last_room().is_some_and(|(url, _)| url == state.server) {
                            save_last_room(None);
                        }
                        self.remembered = None;
                    }
                    _ => {}
                }
            }
            match state.status {
                Status::Online => self.sign_in = false,
                Status::SignIn(_) if std::mem::take(&mut self.sign_in) => sign_in(engine),
                _ => {}
            }
        }
        if engine.microphones.has_changed().unwrap_or(false) {
            page::list_microphones(&engine.microphones.borrow_and_update());
        }
    }
}
