//! Uses the window as a person would, without a screen.

use std::sync::Arc;

use beamspeak_core::{
    Allowed, Attachment, Channel, ChannelAccess, Chat, Contact, ContactAction, Contacts, Direct,
    Earlier, Entry, Erase, FileState, Identity, Inviting, Keep, Limit, Loaded, MAX_TEXT_BYTES,
    Member, OpenInvite, Person, Preview, Ring, Roster, Rules, Sending, Session, Share, ShareKind,
    ShareSize, State, Status, StoredFile, Talk,
};
use beamspeak_desktop::{Command, Icons, Start, Update};
use beamspeak_native::Pictures;
use beamspeak_tower::Layout;
use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    AnyWindowHandle, App, ClipboardEntry, ClipboardItem, ExternalPaths, HeadlessAppContext, Image,
    ImageFormat, Window, px, size,
};

use tokio::sync::watch;

const HERE: &str = "wss://here";

struct Tester {
    cx: HeadlessAppContext,
    window: AnyWindowHandle,
    commands: UnboundedReceiver<Command>,
    updates: UnboundedSender<Update>,
}

impl Tester {
    fn new(connect: bool) -> Self {
        let text = gpui_kit::platform::current_platform(true).text_system();
        let mut cx = HeadlessAppContext::with_asset_source(text, Arc::new(Icons));
        let (command_sender, commands) = unbounded();
        let (updates, receiver) = unbounded();
        let start = Start {
            server: HERE.into(),
            recent: vec![HERE.into(), "wss://before".into()],
            alias: "Ann".into(),
            connect,
            direct_voice: false,
            has_3d: true,
            keep_running: false,
        };
        cx.update(|cx| beamspeak_desktop::open(cx, start, command_sender, receiver));
        cx.run_until_parked();
        let window = cx.update(|cx| cx.windows()[0]);
        let mut tester = Self {
            cx,
            window,
            commands,
            updates,
        };
        tester.act(|_, _| {});
        tester
    }

    /// A window whose client is online in the lobby.
    fn online() -> Self {
        let mut tester = Self::new(true);
        assert!(matches!(tester.command(), Some(Command::Connect { .. })));
        tester.update(at(&state()));
        tester
    }

    fn act(&mut self, action: impl FnOnce(&mut Window, &mut App)) {
        let act = |_, window: &mut Window, cx: &mut App| {
            action(window, cx);
            window.render_frame(cx);
        };
        self.cx.update_window(self.window, act).unwrap();
        self.cx.run_until_parked();
        let draw = |_, window: &mut Window, cx: &mut App| window.render_frame(cx);
        self.cx.update_window(self.window, draw).unwrap();
    }

    fn update(&mut self, update: Update) {
        self.updates.unbounded_send(update).unwrap();
        self.cx.run_until_parked();
        self.act(|_, _| {});
    }

    fn says(&mut self, text: &str) {
        self.update(Update::Talk(Talk::Chat(chat(text))));
    }

    fn command(&mut self) -> Option<Command> {
        loop {
            match self.commands.try_recv().ok() {
                Some(Command::Attend(_)) => {}
                command => return command,
            }
        }
    }
}

fn state() -> State {
    let session = Session::new(Identity::from_seed([7; 32]), None);
    State {
        server: HERE.into(),
        status: Status::Online,
        channel: "lobby".into(),
        channels: ["lobby", "music"]
            .map(|name| Channel {
                name: name.into(),
                ..Default::default()
            })
            .into(),
        ..session.state().clone()
    }
}

/// Someone who looks at this server, and is in voice nowhere else.
fn at(state: &State) -> Update {
    Update::State(Box::new(state.clone()), Box::new(state.clone()))
}

fn chat(text: &str) -> Chat {
    Chat {
        server: HERE.into(),
        channel: "lobby".into(),
        entry: Entry::Message {
            name: "3fa1c2d4".into(),
            text: text.into(),
            timestamp_ms: 0,
            mentions: None,
            number: 3,
            user: [3; 32],
            missed_call: false,
            files: Vec::new(),
        },
        earlier: false,
    }
}

#[test]
fn creating_a_remembered_channel_is_distinct_from_opening_it() {
    for private in [true, false] {
        let mut tester = Tester::online();
        let mut owner = state();
        owner.is_owner = true;
        owner.can_create_channel = true;
        owner.channels[1].remembered = true;
        tester.update(at(&owner));
        tester.act(|window, cx| window.click("new-channel", cx));
        tester.act(|window, cx| window.input("#music", cx));
        let button = if private {
            "create-private-channel"
        } else {
            "create-channel"
        };
        tester.act(|window, cx| window.click(button, cx));
        assert_eq!(
            tester.command(),
            Some(Command::CreateChannel {
                server: HERE.into(),
                name: "music".into(),
                private
            })
        );
        assert_eq!(tester.command(), None);
    }
}

#[test]
fn unlocking_the_identity_retries_without_leaving_or_sending_voice() {
    let mut tester = Tester::new(true);
    let request = tester.command();
    assert!(matches!(
        request,
        Some(Command::Connect {
            direct_voice: false,
            ..
        })
    ));
    tester.update(Update::IdentityProblem("Unlock the keyring.".into()));
    assert_eq!(tester.command(), None);
    tester.act(|window, cx| window.click("connect", cx));
    assert_eq!(tester.command(), request);
    tester.update(at(&state()));
    assert_eq!(tester.command(), None);
}

#[test]
fn choosing_a_microphone_alone_never_joins_voice() {
    let mut tester = Tester::online();
    tester.act(|window, cx| window.click("contacts", cx));
    tester.act(|window, cx| window.click("microphones", cx));
    assert_eq!(tester.command(), Some(Command::ListMicrophones));
    tester.update(Update::Microphones(vec![("input:7".into(), "Desk".into())]));
    tester.act(|window, cx| window.click(("microphone", 1usize), cx));
    assert_eq!(
        tester.command(),
        Some(Command::Microphone(Some("input:7".into())))
    );
    tester.act(|window, cx| window.click("microphones", cx));
    assert_eq!(tester.command(), Some(Command::ListMicrophones));
    tester.update(Update::Microphones(vec![]));
    tester.act(|window, cx| window.click(("microphone", 0usize), cx));
    assert_eq!(tester.command(), Some(Command::Microphone(None)));
    assert_eq!(tester.command(), None);
}

#[test]
fn notification_preference_applies_before_connecting() {
    let mut tester = Tester::new(false);
    tester.update(Update::Notifications(false));
    tester.act(|window, cx| window.click("connect", cx));
    assert!(matches!(tester.command(), Some(Command::Connect { .. })));
    tester.update(at(&state()));
    tester.act(|window, cx| window.click("contacts", cx));
    tester.act(|window, cx| window.click("notifications", cx));
    assert_eq!(tester.command(), Some(Command::Notifications(true)));
}

#[test]
fn connecting_and_leaving() {
    let mut tester = Tester::new(false);
    assert_eq!(tester.command(), None);
    tester.act(|window, cx| window.click("connect", cx));
    let connect = Command::Connect {
        server: HERE.into(),
        alias: "Ann".into(),
        direct_voice: false,
    };
    assert_eq!(tester.command(), Some(connect.clone()));
    tester.update(at(&state()));
    tester.act(|window, cx| window.click("disconnect", cx));
    assert_eq!(tester.command(), Some(Command::Disconnect));

    // News from the server just left does not bring it back.
    tester.update(at(&state()));
    tester.act(|window, cx| window.click("connect", cx));
    assert_eq!(tester.command(), Some(connect));
    tester.update(Update::Problem("bad address".into()));
    assert_eq!(tester.command(), Some(Command::Disconnect));

    tester.act(|window, cx| window.click("options", cx));
    tester.act(|window, cx| window.click("direct-voice", cx));
    tester.act(|window, cx| window.click("connect", cx));
    assert!(matches!(
        tester.command(),
        Some(Command::Connect {
            direct_voice: true,
            ..
        })
    ));
}

#[test]
fn leaving_for_3d() {
    let mut tester = Tester::online();
    tester.act(|window, cx| window.click("visit-3d", cx));
    assert_eq!(tester.command(), Some(Command::VisitIn3d));
    tester.act(|window, cx| window.click("connect", cx));
    assert!(matches!(tester.command(), Some(Command::Connect { .. })));
}

#[test]
fn mentions_are_completed_with_keys_or_the_mouse() {
    let mut tester = Tester::online();
    let writers = ["Bob", "Ann/bot", "Bobby"].map(String::from).into();
    let state = State {
        handle: "Ann".into(),
        writers,
        mentioned: ["later".to_string()].into(),
        ..state()
    };
    tester.update(at(&state));
    tester.act(|window, cx| window.input("hi @bo", cx));
    // Bob, Bobby, and then the bot.
    tester.act(|window, cx| window.press("down", cx));
    tester.act(|window, cx| window.press("enter", cx));
    assert_eq!(tester.command(), None);
    tester.act(|window, cx| window.input("and @bot", cx));
    tester.act(|window, cx| window.click(("suggestion", 0usize), cx));
    tester.act(|window, cx| window.press("enter", cx));
    let sent = Command::Say("hi @Bobby and @Ann/bot".into());
    assert_eq!(tester.command(), Some(sent));

    tester.act(|window, cx| window.input("@bo", cx));
    tester.act(|window, cx| window.press("escape", cx));
    tester.act(|window, cx| window.press("enter", cx));
    assert_eq!(tester.command(), Some(Command::Say("@bo".into())));

    // The channel is listed because of the mention.
    tester.act(|window, cx| window.click(("channel", 2usize), cx));
    assert_eq!(tester.command(), Some(Command::Join("later".into())));
}

#[test]
fn private_conversations_open_beside_the_channels() {
    let mut tester = Tester::online();
    let bob = Direct {
        people: vec!["Bob".into()],
        newest: 1,
        ..Default::default()
    };
    let main = State {
        handle: "Ann".into(),
        has_directs: true,
        directs: [("direct/1".to_string(), bob)].into(),
        ..state()
    };
    tester.update(at(&main));
    tester.act(|window, cx| window.click(("direct", 0usize), cx));
    let shown = Command::ShowDirect("direct/1".into());
    assert_eq!(tester.command(), Some(shown.clone()));
    let phone = State {
        channel: "direct/1".into(),
        ..main.clone()
    };
    tester.update(Update::Phone(Some(Box::new(phone.clone()))));
    tester.act(|window, cx| window.input("psst", cx));
    tester.act(|window, cx| window.press("enter", cx));
    assert_eq!(tester.command(), Some(Command::SayDirect("psst".into())));
    tester.act(|window, cx| window.click("call", cx));
    assert_eq!(tester.command(), Some(Command::SetCall(true)));

    // The call goes on in the channel, and leads back.
    let call = State {
        in_voice: true,
        ..phone.clone()
    };
    let away = Update::State(Box::new(main.clone()), Box::new(call));
    tester.update(away);
    tester.update(Update::Phone(None));
    tester.act(|window, cx| window.click("return", cx));
    assert_eq!(tester.command(), Some(shown));
    tester.act(|window, cx| window.input("hello all", cx));
    tester.act(|window, cx| window.press("enter", cx));
    assert_eq!(tester.command(), Some(Command::Say("hello all".into())));
    tester.update(Update::Phone(Some(Box::new(phone))));
    tester.act(|window, cx| window.click(("channel", 0usize), cx));
    assert_eq!(tester.command(), Some(Command::Join("lobby".into())));
}

#[test]
fn the_client_goes_on_without_a_window_if_the_user_wants_that() {
    let mut tester = Tester::online();
    tester.act(|window, cx| window.click("contacts", cx));
    tester.act(|window, cx| window.click("keep-running", cx));
    assert_eq!(tester.command(), Some(Command::KeepRunning(true)));
    tester.act(|window, cx| window.click(("channel", 0usize), cx));
    while tester.command().is_some() {}
    tester.act(|window, cx| window.input("half a mess", cx));

    let close = |_, window: &mut Window, _: &mut App| window.remove_window();
    tester.cx.update_window(tester.window, close).unwrap();
    tester.cx.run_until_parked();
    assert!(tester.cx.update(|cx| cx.windows().is_empty()));
    assert_eq!(tester.command(), Some(Command::Hidden(true)));
    // Things happen meanwhile.
    let elsewhere = State {
        channel: "music".into(),
        ..state()
    };
    for update in [
        Update::Talk(Talk::Chat(chat("still there?"))),
        at(&elsewhere),
    ] {
        tester.updates.unbounded_send(update).unwrap();
        tester.cx.run_until_parked();
    }

    tester.cx.update(beamspeak_desktop::show);
    tester.cx.run_until_parked();
    tester.window = tester.cx.update(|cx| cx.windows()[0]);
    assert_eq!(tester.command(), Some(Command::Hidden(false)));
    tester.act(|_, _| {});
    tester.act(|window, cx| window.input("age", cx));
    tester.act(|window, cx| window.press("enter", cx));
    assert_eq!(
        tester.command(),
        Some(Command::Say("half a message".into()))
    );
}

#[test]
fn calls_are_answered_and_declined_from_anywhere() {
    let mut tester = Tester::online();
    let ring = |scope: &str| Ring {
        server: "wss://there".into(),
        scope: scope.into(),
        id: scope.into(),
        from: "Bob".into(),
        user: [2; 32],
        with: Vec::new(),
        quiet: false,
        expires_ms: 0,
    };
    let ringing = State {
        ringing: vec![ring("direct/a"), ring("direct/b")],
        has_directs: true,
        ..state()
    };
    tester.update(at(&ringing));
    let place = |scope: &str| ("wss://there".to_string(), scope.to_string());
    tester.act(|window, cx| window.click(("decline", 1usize), cx));
    let (server, scope) = place("direct/b");
    assert_eq!(tester.command(), Some(Command::Decline { server, scope }));
    tester.act(|window, cx| window.click(("answer", 0usize), cx));
    let (server, scope) = place("direct/a");
    assert_eq!(tester.command(), Some(Command::Answer { server, scope }));

    tester.act(|window, cx| window.click("silence", cx));
    let silence = Command::Silence("lobby".into(), true);
    assert_eq!(tester.command(), Some(silence));
    let silenced = State {
        silenced: ["lobby".to_string()].into(),
        has_directs: true,
        ..state()
    };
    tester.update(at(&silenced));
    tester.act(|window, cx| window.click("silence", cx));
    let silence = Command::Silence("lobby".into(), false);
    assert_eq!(tester.command(), Some(silence));
}

#[test]
fn messages_are_sent_on_enter_and_kept_while_offline() {
    let mut tester = Tester::online();
    tester.act(|window, cx| {
        window.input("one", cx);
        window.press("shift-enter", cx);
        window.input("two", cx);
        window.press("enter", cx);
    });
    assert_eq!(tester.command(), Some(Command::Say("one\ntwo".into())));

    let offline = State {
        status: Status::Offline("gone".into()),
        ..state()
    };
    tester.update(at(&offline));
    tester.act(|window, cx| {
        window.input("later", cx);
        window.press("enter", cx);
    });
    assert_eq!(tester.command(), None);
    tester.update(at(&state()));
    tester.act(|window, cx| window.press("enter", cx));
    assert_eq!(tester.command(), Some(Command::Say("later".into())));
}

#[test]
fn voice_by_button_and_by_key() {
    let mut tester = Tester::online();
    tester.act(|window, cx| window.press("f3", cx));
    assert_eq!(tester.command(), None, "there is nothing to mute yet");
    tester.act(|window, cx| window.click("voice", cx));
    assert_eq!(tester.command(), Some(Command::SetVoice(true)));

    let talking = State {
        in_voice: true,
        ..state()
    };
    tester.update(at(&talking));
    tester.act(|window, cx| window.click("mute", cx));
    assert_eq!(tester.command(), Some(Command::SetMuted(true)));
    tester.act(|window, cx| window.press("f4", cx));
    assert_eq!(tester.command(), Some(Command::SetCaptions(true)));
    tester.act(|window, cx| window.press("f3", cx));
    assert_eq!(tester.command(), Some(Command::SetMuted(true)));
    tester.act(|window, cx| window.press("f2", cx));
    assert_eq!(tester.command(), Some(Command::SetVoice(false)));
}

#[test]
fn narrow_windows_keep_everything_reachable() {
    let mut tester = Tester::online();
    tester.act(|window, cx| {
        window.resize(size(px(480.), px(400.)));
        window.bounds_changed(cx);
    });
    tester.act(|window, _| {
        assert_eq!(window.viewport_size().width, px(480.));
        for button in ["send", "voice", "disconnect"] {
            let bounds = window.find(button).bounds();
            assert!(bounds.right() <= px(480.), "{button} at {bounds:?}");
            assert!(bounds.bottom() <= px(400.), "{button} at {bounds:?}");
        }
    });
}

#[test]
fn hostile_messages_do_no_harm() {
    let mut tester = Tester::online();
    // Repeated alone, then as an opening and closing around something.
    for unit in [
        ">", "> ", "- ", "1. ", "1.\t", "[", "![", "*", "`", "|", "|-", "<b>", "\n", "&#0;",
        "\u{202e}",
    ] {
        tester.says(&unit.repeat(MAX_TEXT_BYTES / unit.len()));
    }
    for (open, close) in [
        ("*a ", " a*"),
        ("**a ", " a**"),
        ("~~a _b ", " b_ a~~"),
        ("![", "](a)"),
        ("[^", "]"),
        ("<b>", "</b>"),
        ("(", ")"),
    ] {
        let depth = MAX_TEXT_BYTES / (open.len() + close.len()) - 1;
        let text = [&open.repeat(depth), "x", &close.repeat(depth)].concat();
        println!("{open} {close}");
        tester.says(&text);
    }
    let steps = (0..60).map(|depth| format!("{}- x\n", "  ".repeat(depth)));
    tester.says(&steps.collect::<String>());
    let steps = (0..24).map(|depth| format!("{}\n", ">".repeat(depth) + "- x"));
    tester.says(&steps.collect::<String>());
    let (row, rule) = ("|a".repeat(500), "|-".repeat(500));
    tester.says(&format!("{row}|\n{rule}|\n{row}|\n"));
}

#[test]
fn long_histories_stay_quick() {
    let mut tester = Tester::online();
    for i in 0..10_500 {
        let update = Update::Talk(Talk::Chat(chat(&format!("**message** {i}"))));
        tester.updates.unbounded_send(update).unwrap();
    }
    tester.cx.run_until_parked();
    tester.act(|_, _| {});
    let start = std::time::Instant::now();
    for _ in 0..20 {
        tester.act(|_, _| {});
    }
    let frame = start.elapsed() / 40;
    println!("{frame:?} per frame");
    assert!(frame.as_millis() < 100, "{frame:?} per frame");
}

#[test]
fn owners_manage_who_has_access() {
    let mut tester = Tester::online();
    // Everything is in view without scrolling.
    tester.act(|window, cx| {
        window.resize(size(px(1080.), px(1400.)));
        window.bounds_changed(cx);
    });
    let owner = State {
        can_invite: true,
        can_manage: true,
        is_owner: true,
        ..state()
    };
    let invite_for = |people, channel: &str, history| Command::Invite {
        people,
        channel: channel.into(),
        history,
    };
    tester.update(at(&owner));
    tester.act(|window, cx| window.click("members", cx));
    assert_eq!(tester.command(), Some(Command::WatchMembers(true)));
    tester.act(|window, cx| window.click("invite", cx));
    assert_eq!(tester.command(), Some(invite_for(1, "", false)));
    tester.act(|window, cx| {
        window.click("invited", cx);
        window.input("2", cx);
        window.click("invite", cx);
    });
    assert_eq!(tester.command(), Some(invite_for(21, "", false)));
    tester.act(|window, cx| window.click("invite", cx));
    assert_eq!(tester.command(), Some(invite_for(1, "", false)));

    let person = |user, is_owner| Person {
        user,
        name: "Bob".into(),
        is_owner,
        is_me: is_owner,
        ..Default::default()
    };
    let invite = OpenInvite {
        code: "c0de".into(),
        link: "https://here/#invite=c0de".into(),
        people: 1,
        ..Default::default()
    };
    let listed = State {
        invite: Some(invite.clone()),
        roster: Some(Roster {
            people: vec![person([1; 32], true), person([2; 32], false)],
            invites: vec![invite.clone()],
            inviting: Inviting::Selected(Default::default()),
        }),
        ..owner.clone()
    };
    tester.update(at(&listed));
    tester.act(|window, cx| window.click("dismiss-invite", cx));
    assert_eq!(tester.command(), Some(Command::DismissInvite));
    tester.act(|window, cx| window.click(("cancel", 0_usize), cx));
    assert_eq!(tester.command(), Some(Command::CancelInvite("c0de".into())));
    tester.act(|window, cx| window.click(("remove", 1_usize), cx));
    assert_eq!(tester.command(), None, "it asks once more");
    tester.act(|window, cx| window.click(("remove", 1_usize), cx));
    assert_eq!(tester.command(), Some(Command::RemoveMember([2; 32])));

    tester.act(|window, cx| window.click(("inviter", 0_usize), cx));
    let bob = Inviting::Selected([[2; 32]].into());
    assert_eq!(tester.command(), Some(Command::SetInviting(bob)));

    tester.act(|window, cx| window.click(("channel", 1_usize), cx));
    assert_eq!(tester.command(), Some(Command::WatchMembers(false)));
    assert_eq!(tester.command(), Some(Command::DismissInvite));
    assert_eq!(tester.command(), Some(Command::Join("music".into())));

    // The same for one channel.
    tester.update(at(&owner));
    tester.act(|window, cx| window.click("access", cx));
    assert_eq!(tester.command(), Some(Command::WatchMembers(true)));
    let watch = |name: Option<&str>| Command::WatchChannel(name.map(Into::into));
    assert_eq!(tester.command(), Some(watch(Some("lobby"))));
    let managed = State {
        access: Some(ChannelAccess {
            name: "lobby".into(),
            private: true,
            inviting: Inviting::Owners,
            people: vec![person([2; 32], false)],
            invites: vec![invite],
        }),
        ..owner.clone()
    };
    tester.update(at(&managed));
    tester.act(|window, cx| window.click("past", cx));
    tester.act(|window, cx| window.click("invite", cx));
    assert_eq!(tester.command(), Some(invite_for(1, "lobby", true)));
    for key in ["inviting", "entry"] {
        tester.act(|window, cx| window.click(key, cx));
        let down = if key == "inviting" { 3 } else { 1 };
        for key in vec!["down"; down].into_iter().chain(["enter"]) {
            tester.act(|window, cx| window.press(key, cx));
        }
    }
    let rules = |private, inviting| Command::SetChannel {
        name: "lobby".into(),
        private,
        inviting,
    };
    assert_eq!(tester.command(), Some(rules(true, Inviting::Anyone)));
    assert_eq!(tester.command(), None, "all could read what it kept");
    tester.act(|window, cx| window.click("open-up", cx));
    assert_eq!(tester.command(), Some(rules(false, Inviting::Owners)));
    for _ in 0..2 {
        assert_eq!(tester.command(), None, "it asks once more");
        tester.act(|window, cx| window.click(("remove", 0_usize), cx));
    }
    let revoke = Command::Revoke {
        channel: "lobby".into(),
        user: Some([2; 32]),
    };
    assert_eq!(tester.command(), Some(revoke));

    // Someone took that channel away.
    let home = State {
        channel: String::new(),
        ..owner
    };
    tester.update(at(&home));
    assert_eq!(tester.command(), Some(Command::WatchMembers(false)));
    assert_eq!(tester.command(), Some(watch(None)));
}

#[test]
fn the_window_begins_with_the_contacts() {
    let mut tester = Tester::online();
    let person = |user: u8, handle: &str| Contact {
        account: [user; 32],
        handle: handle.into(),
        online: false,
    };
    let home = State {
        channel: String::new(),
        accounts: "https://accounts".into(),
        handle: "Ann".into(),
        has_directs: true,
        contacts: Contacts {
            known: true,
            people: vec![person(2, "Bob")],
            asking: vec![person(3, "Eve")],
            asked: vec![person(4, "Zoe")],
            ..Default::default()
        },
        ..state()
    };
    tester.update(at(&home));
    let contact = |action| Some(Command::Contact(action));
    tester.act(|window, cx| window.click(("accept", 0_usize), cx));
    assert_eq!(tester.command(), contact(ContactAction::Ask([3; 32])));
    tester.act(|window, cx| window.click(("decline", 0_usize), cx));
    assert_eq!(tester.command(), contact(ContactAction::Decline([3; 32])));
    tester.act(|window, cx| window.click(("withdraw", 0_usize), cx));
    assert_eq!(tester.command(), contact(ContactAction::Remove([4; 32])));
    tester.act(|window, cx| window.click(("write", 0_usize), cx));
    assert_eq!(tester.command(), Some(Command::WriteTo(vec!["Bob".into()])));
    tester.act(|window, cx| window.click("contact-0", cx));
    for key in ["down", "enter"] {
        tester.act(|window, cx| window.press(key, cx));
    }
    assert_eq!(tester.command(), None, "it asks first");
    tester.act(|window, cx| window.click("confirm", cx));
    assert_eq!(tester.command(), contact(ContactAction::Remove([2; 32])));
    tester.act(|window, cx| {
        window.click("their-link", cx);
        window.input("https://accounts/#contact=1", cx);
        window.press("enter", cx);
    });
    let look = ContactAction::Look("https://accounts/#contact=1".into());
    assert_eq!(tester.command(), contact(look));

    // A channel can be closed without leaving the server.
    tester.update(at(&state()));
    tester.act(|window, cx| window.click("close-channel", cx));
    assert_eq!(tester.command(), Some(Command::Join(String::new())));
    tester.act(|window, cx| window.click("contacts", cx));
    tester.act(|window, cx| window.click(("channel", 0_usize), cx));
    assert_eq!(tester.command(), Some(Command::Join("lobby".into())));
}

#[test]
fn an_invite_is_explained_before_it_is_accepted() {
    let mut tester = Tester::online();
    let invited = State {
        channel: String::new(),
        status: Status::Refused("accept the invite first".into()),
        preview: Some(Preview {
            code: "ch-1".into(),
            channel: "den".into(),
            history: false,
            known: false,
            guest: true,
        }),
        ..state()
    };
    tester.update(at(&invited));
    tester.act(|window, cx| window.click("accept-invite", cx));
    assert_eq!(tester.command(), Some(Command::AcceptInvite));
    // There is nothing else for a stranger.
    tester.act(|window, cx| window.click("decline-invite", cx));
    assert_eq!(tester.command(), Some(Command::DeclineInvite));
    assert_eq!(tester.command(), Some(Command::Disconnect));
}

#[test]
fn servers_are_chosen_and_managed_at_home() {
    const THERE: &str = "wss://there";
    let mut tester = Tester::online();
    let mut layout = Layout::default();
    layout.add("Here", HERE).unwrap();
    layout.add("There", THERE).unwrap();
    layout.add("Far", "wss://far").unwrap();
    tester.update(Update::Servers(layout.clone(), true));
    let talking = State {
        in_voice: true,
        ..state()
    };
    tester.update(at(&talking));
    tester.act(|window, cx| window.click(("server", 1_usize), cx));
    let show = |server: &str| Command::Show {
        server: server.into(),
        channel: String::new(),
    };
    assert_eq!(tester.command(), Some(show(THERE)));

    // Voice stays where it was.
    let there = State {
        server: THERE.into(),
        needs_invite: true,
        status: Status::Refused("you need an invite".into()),
        ..state()
    };
    let update = |there: &State| Update::State(Box::new(there.clone()), Box::new(talking.clone()));
    tester.update(update(&there));
    tester.act(|window, cx| window.click("mute", cx));
    assert_eq!(tester.command(), Some(Command::SetMuted(true)));
    tester.act(|window, cx| {
        window.click("invite-link", cx);
        window.input("https://there/#invite=1", cx);
        window.click("use-invite", cx);
    });
    let invite = Command::UseInvite("https://there/#invite=1".into());
    assert_eq!(tester.command(), Some(invite));
    let there = State {
        server: THERE.into(),
        ..state()
    };
    tester.update(update(&there));
    tester.act(|window, cx| window.click("talk-here", cx));
    assert_eq!(tester.command(), Some(Command::SetVoice(true)));
    tester.act(|window, cx| window.click("return", cx));
    let back = Command::Show {
        server: HERE.into(),
        channel: "lobby".into(),
    };
    assert_eq!(tester.command(), Some(back));

    tester.update(at(&state()));
    tester.act(|window, cx| window.click("servers", cx));
    tester.act(|window, cx| window.click(("later", 1_usize), cx));
    layout.shift(THERE, HERE, true);
    assert_eq!(tester.command(), Some(Command::SetServers(layout.clone())));
    tester.update(Update::Servers(layout.clone(), true));
    tester.act(|window, cx| window.click(("remove-server", 2_usize), cx));
    assert_eq!(tester.command(), None, "it asks once more");
    tester.act(|window, cx| window.click(("remove-server", 2_usize), cx));
    layout.remove(THERE).unwrap();
    assert_eq!(tester.command(), Some(Command::SetServers(layout.clone())));
    tester.act(|window, cx| window.click(("rename", 1_usize), cx));
    tester.act(|window, cx| {
        window.input("Farther", cx);
        window.press("enter", cx);
    });
    let Some(Command::SetServers(renamed)) = tester.command() else {
        panic!("nothing was renamed");
    };
    assert!(renamed.list(HERE)[1].name.contains("Farther"));
}

#[test]
fn going_back_to_a_recent_server() {
    let mut tester = Tester::new(false);
    tester.act(|window, cx| window.click(("recent", 1_usize), cx));
    let Some(Command::Connect { server, alias, .. }) = tester.command() else {
        panic!("it does not connect");
    };
    assert_eq!((&*server, &*alias), ("wss://before", "Ann"));
}

#[test]
fn another_server_becomes_home_only_when_confirmed() {
    const THERE: &str = "wss://there";
    let mut tester = Tester::online();
    let mut layout = Layout::default();
    layout.add("Here", HERE).unwrap();
    layout.add("There", THERE).unwrap();
    tester.update(Update::Servers(layout, false));
    let there = State {
        server: THERE.into(),
        ..state()
    };
    tester.update(at(&there));
    tester.act(|window, cx| window.click("move-home", cx));
    assert_eq!(tester.command(), None);
    tester.act(|window, cx| window.click("make-home", cx));
    let Some(Command::Connect { server, .. }) = tester.command() else {
        panic!("it does not connect");
    };
    assert_eq!(server, THERE);

    // The one from before is now a recent one.
    tester.update(at(&there));
    tester.act(|window, cx| window.click("disconnect", cx));
    assert_eq!(tester.command(), Some(Command::Disconnect));
    tester.act(|window, cx| window.click(("recent", 1_usize), cx));
    let back = tester.command();
    assert!(matches!(back, Some(Command::Connect { server, .. }) if server == HERE));
}

#[test]
fn owners_choose_how_long_messages_are_kept() {
    let mut tester = Tester::online();
    let keeping = |limit, writable| State {
        keep: Some(Keep {
            limit,
            writable,
            settled: true,
        }),
        ..state()
    };
    tester.update(at(&keeping(Limit::Nothing, true)));
    let choose = |tester: &mut Tester, down: usize| {
        tester.act(|window, cx| window.click("keep", cx));
        for key in vec!["down"; down].into_iter().chain(["enter"]) {
            tester.act(|window, cx| window.press(key, cx));
        }
    };
    choose(&mut tester, 6);
    let forever = Command::SetKeep(Limit::Forever);
    assert_eq!(tester.command(), Some(forever));

    // What deletes messages needs another click.
    tester.update(at(&keeping(Limit::Forever, true)));
    choose(&mut tester, 1);
    assert_eq!(tester.command(), None);
    tester.act(|window, cx| window.click("keep-messages", cx));
    choose(&mut tester, 1);
    tester.act(|window, cx| window.click("delete-messages", cx));
    let nothing = Command::SetKeep(Limit::Nothing);
    assert_eq!(tester.command(), Some(nothing));
}

#[test]
fn earlier_messages_load_at_the_start() {
    let mut tester = Tester::online();
    tester.says("now");
    let more = State {
        earlier: Earlier::More,
        ..state()
    };
    tester.update(at(&more));
    assert_eq!(tester.command(), Some(Command::LoadEarlier));
    assert_eq!(tester.command(), None, "one request at a time");
    for index in 0..100 {
        tester.update(Update::Talk(Talk::Chat(Chat {
            earlier: true,
            ..chat(&format!("earlier {index}"))
        })));
    }
    tester.update(at(&more));
    assert_eq!(tester.command(), None, "the start is out of view");
}

#[test]
fn messages_and_people_have_options() {
    let mut tester = Tester::online();
    let owner = State {
        is_owner: true,
        user: [7; 32],
        ..state()
    };
    tester.update(at(&owner));
    tester.says("rude");
    // Copy, delete, report, block.
    let choose = |tester: &mut Tester, down: usize| {
        tester.act(|window, cx| window.click("options-1", cx));
        for key in vec!["down"; down].into_iter().chain(["enter"]) {
            tester.act(|window, cx| window.press(key, cx));
        }
    };
    choose(&mut tester, 2);
    tester.act(|window, cx| window.click("cancel", cx));
    assert_eq!(tester.command(), None);
    choose(&mut tester, 2);
    tester.act(|window, cx| window.click("confirm", cx));
    let erase = Command::Erase {
        channel: "lobby".into(),
        number: 3,
    };
    assert_eq!(tester.command(), Some(erase));
    choose(&mut tester, 3);
    tester.act(|window, cx| window.input("hurts", cx));
    tester.act(|window, cx| window.click("confirm", cx));
    let report = Command::Report {
        channel: "lobby".into(),
        user: [3; 32],
        number: 3,
        text: "rude".into(),
        files: Vec::new(),
        reason: "hurts".into(),
    };
    assert_eq!(tester.command(), Some(report));
    choose(&mut tester, 4);
    tester.act(|window, cx| window.click("confirm", cx));
    let block = |blocked| Command::Block {
        user: [3; 32],
        name: "3fa1c2d4".into(),
        blocked,
    };
    assert_eq!(tester.command(), Some(block(true)));

    // Blocked people who are away are listed, to be unblocked.
    tester.update(Update::Talk(Talk::Erase(Erase::Author([3; 32]))));
    let blocking = State {
        blocked: [([3; 32], "3fa1c2d4".into())].into(),
        ..owner
    };
    tester.update(at(&blocking));
    tester.act(|window, cx| window.click("contacts", cx));
    let account = State {
        accounts: "https://accounts".into(),
        handle: "Ann".into(),
        ..blocking
    };
    tester.update(at(&account));
    tester.act(|window, cx| window.click(("unblock", 0_usize), cx));
    assert_eq!(tester.command(), Some(block(false)));
}

fn png(width: u32, height: u32) -> Vec<u8> {
    let mut data = std::io::Cursor::new(Vec::new());
    let picture = image::RgbaImage::from_pixel(width, height, image::Rgba([9, 90, 200, 255]));
    picture
        .write_to(&mut data, image::ImageFormat::Png)
        .unwrap();
    data.into_inner()
}

fn paste(tester: &mut Tester, entry: ClipboardEntry) {
    let entries = vec![entry];
    tester.act(|window, cx| {
        cx.write_to_clipboard(ClipboardItem { entries });
        window.press("secondary-v", cx);
    });
}

#[test]
fn files_go_along_with_a_message() {
    let mut tester = Tester::online();
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");
    let file = || ClipboardEntry::ExternalPaths(ExternalPaths([path.into()].into_iter().collect()));
    tester.act(|window, _| assert!(window.try_find("attach").is_none()));
    paste(&mut tester, file());
    tester.act(|window, cx| window.press("enter", cx));
    assert_eq!(tester.command(), None, "this server takes none");

    let allowed = State {
        file_limit: 1 << 20,
        ..state()
    };
    tester.update(at(&allowed));
    tester.act(|window, _| assert!(window.try_find("attach").is_some()));
    paste(&mut tester, file());
    let picture = Image::from_bytes(ImageFormat::Png, png(30, 20));
    paste(&mut tester, ClipboardEntry::Image(picture));
    paste(&mut tester, file());
    tester.act(|window, cx| window.click(("remove-file", 3_usize), cx));
    tester.act(|window, cx| window.press("enter", cx));
    let Some(Command::SendFiles {
        channel,
        text,
        files,
    }) = tester.command()
    else {
        panic!("nothing was sent");
    };
    assert_eq!((&*channel, &*text), ("lobby", ""));
    assert_eq!(files.len(), 2);
    assert_eq!(files[0].name, "Cargo.toml");
    assert_eq!(files[0].data, std::fs::read(path).unwrap());
    assert_eq!((files[1].width, files[1].height), (30, 20));
    tester.act(|window, cx| window.press("enter", cx));
    assert_eq!(tester.command(), None, "they go only once");

    let sending = Sending {
        id: 4,
        name: "2 files".into(),
        percent: 30,
    };
    tester.update(at(&State {
        sending: vec![sending],
        ..allowed
    }));
    tester.act(|window, cx| window.click(("cancel-sending", 4_usize), cx));
    let cancel = Command::CancelSending("lobby".into(), 4);
    assert_eq!(tester.command(), Some(cancel));
}

#[test]
fn pictures_show_in_messages_and_in_full() {
    let mut tester = Tester::online();
    let stored = |id| {
        let mut file = StoredFile::default();
        file.id = [id; 16];
        file
    };
    let picture = Attachment {
        server: HERE.into(),
        scope: "lobby".into(),
        content: stored(1),
        preview: Some(stored(2)),
        name: "sea.jpg".into(),
        media_type: "image/jpeg".into(),
        width: 1600,
        height: 1200,
        ..Default::default()
    };
    let page = Attachment {
        content: stored(3),
        preview: None,
        name: "page.html".into(),
        media_type: "text/html".into(),
        ..picture.clone()
    };
    let mut said = chat("");
    if let Entry::Message { files, .. } = &mut said.entry {
        *files = vec![picture.clone(), page];
    }
    tester.update(Update::Talk(Talk::Chat(said)));
    let load = |file: &StoredFile| Command::LoadFile(picture.clone(), file.clone());
    assert_eq!(tester.command(), Some(load(&stored(2))));
    assert_eq!(tester.command(), None, "only what is drawn loads by itself");
    let loaded = |id, state| {
        Update::Talk(Talk::File(Loaded {
            id: [id; 16],
            state,
        }))
    };
    tester.update(loaded(2, FileState::Here(Arc::new(png(96, 72)))));
    let hex = |id: &str| id.repeat(16);
    tester.act(|window, _| {
        assert!(window.try_find(format!("picture-{}", hex("03"))).is_none());
    });

    tester.act(|window, cx| window.click(format!("picture-{}", hex("01")), cx));
    assert_eq!(tester.command(), Some(load(&stored(1))));
    tester.update(loaded(1, FileState::Loading(50)));
    tester.update(loaded(1, FileState::Here(Arc::new(png(1600, 1200)))));
    tester.act(|window, cx| window.press("escape", cx));
    tester.act(|window, _| assert!(window.try_find("close-viewer").is_none()));

    // It can be tried again if it is not there.
    for _ in 0..2 {
        tester.act(|window, cx| window.click(format!("picture-{}", hex("01")), cx));
        assert_eq!(tester.command(), Some(load(&stored(1))));
        tester.update(loaded(1, FileState::Gone));
        tester.act(|window, cx| window.click("close-viewer", cx));
    }
}

#[test]
fn owners_decide_about_files_and_sharing() {
    let mut tester = Tester::online();
    tester.act(|window, cx| {
        window.resize(size(px(1080.), px(1400.)));
        window.bounds_changed(cx);
    });
    let owner = State {
        can_manage: true,
        is_owner: true,
        ..state()
    };
    tester.update(at(&owner));
    tester.act(|window, cx| window.click("members", cx));
    assert_eq!(tester.command(), Some(Command::WatchMembers(true)));
    let rules = Rules {
        sharing: Allowed::Members,
        files: Allowed::Members,
        file_space: 5 << 30,
        file_space_used: 3 << 20,
    };
    tester.update(at(&State {
        roster: Some(Roster::default()),
        rules: Some(rules),
        ..owner
    }));
    let mut choose = |id: &'static str, downs| {
        tester.act(|window, cx| window.click(id, cx));
        for key in vec!["down"; downs].into_iter().chain(["enter"]) {
            tester.act(|window, cx| window.press(key, cx));
        }
        tester.command()
    };
    let nobody = Rules {
        files: Allowed::Nobody,
        ..rules
    };
    assert_eq!(choose("files", 1), Some(Command::SetRules(nobody)));
    let everyone = Rules {
        sharing: Allowed::Everyone,
        ..rules
    };
    assert_eq!(choose("sharing", 3), Some(Command::SetRules(everyone)));
    let small = Rules {
        file_space: 1 << 30,
        ..rules
    };
    assert_eq!(choose("space", 1), Some(Command::SetRules(small)));
}

fn sharing(shares: Vec<Share>) -> State {
    let member = |name: &str| Member {
        name: name.into(),
        ..Default::default()
    };
    State {
        in_voice: true,
        can_share: true,
        members: [("b".into(), member("Bob")), ("e".into(), member("Eve"))].into(),
        shares,
        ..state()
    }
}

fn share(number: u32, watching: Option<ShareSize>) -> Share {
    Share {
        number,
        sharer: "b".into(),
        place: None,
        kind: ShareKind::Window,
        sound: false,
        watching,
        watchers: Vec::new(),
    }
}

#[test]
fn people_choose_what_to_watch() {
    let mut tester = Tester::online();
    tester.update(at(&sharing(vec![share(5, None)])));
    tester.act(|window, cx| window.click(("watch", 5_usize), cx));
    let watch = |number, size| Some(Command::Watch(number, size));
    assert_eq!(tester.command(), watch(5, Some(ShareSize::Full)));

    let (pictures, receiver) = watch::channel(Pictures::default());
    tester.update(Update::Pictures(receiver));
    let picture = |width, height| {
        Arc::new(beamspeak_native::Image {
            width,
            height,
            pixels: vec![200; width * height * 4],
        })
    };
    let both = [(5, picture(64, 36)), (6, picture(16, 9))];
    pictures.send_modify(|it| it.others = both.into());
    let shares = vec![
        share(5, Some(ShareSize::Full)),
        share(6, Some(ShareSize::Small)),
    ];
    tester.update(at(&sharing(shares)));
    tester.act(|window, cx| window.click(("small", 6_usize), cx));
    assert_eq!(tester.command(), watch(6, Some(ShareSize::Full)));
    tester.act(|window, cx| window.click(("leave", 5_usize), cx));
    assert_eq!(tester.command(), watch(5, None));

    let fills = |tester: &mut Tester| {
        let mut fills = false;
        tester.act(|window, _| fills = window.try_find("filled").is_some());
        fills
    };
    tester.act(|window, cx| window.click(("fill", 5_usize), cx));
    assert!(fills(&mut tester));
    tester.act(|window, cx| window.press("escape", cx));
    assert!(!fills(&mut tester));
    tester.act(|window, cx| window.click(("large", 5_usize), cx));
    assert!(fills(&mut tester));
    // Whatever the user looked at is over.
    tester.update(at(&sharing(Vec::new())));
    assert!(!fills(&mut tester));
    drop(pictures);
    tester.act(|_, _| {});
}

#[test]
fn people_share_and_stop() {
    let mut tester = Tester::online();
    tester.update(at(&sharing(Vec::new())));
    tester.act(|window, cx| window.click("share-screen", cx));
    assert_eq!(tester.command(), Some(Command::ShareScreen));
    tester.act(|window, cx| window.click("share-camera", cx));
    assert_eq!(tester.command(), Some(Command::ShareCamera));
    let own = Share {
        place: Some(1),
        watchers: vec!["b".into(), "e".into()],
        ..share(9, None)
    };
    tester.update(at(&sharing(vec![own])));
    tester.act(|window, cx| window.click(("stop-share", 1_usize), cx));
    assert_eq!(tester.command(), Some(Command::StopShare(1)));
}
