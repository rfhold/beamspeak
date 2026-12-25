//! Uses the window as a person would, without a screen.

use std::sync::Arc;

use beamspeak_core::{
    Chat, Entry, Identity, MAX_TEXT_BYTES, OpenInvite, Person, Roster, Session, State, Status,
};
use beamspeak_desktop::{Command, Icons, Start, Update};
use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use gpui_kit::test::TestWindowExt;
use gpui_kit::{AnyWindowHandle, App, HeadlessAppContext, Window, px, size};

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
            server: "ws://here".into(),
            alias: "Ann".into(),
            connect,
            direct_voice: false,
            through: None,
            has_3d: true,
            channels: vec!["lobby".into(), "music".into()],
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
        tester.update(Update::State(Box::new(state())));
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
        self.update(Update::Chat(chat(text)));
    }

    fn command(&mut self) -> Option<Command> {
        self.commands.try_recv().ok()
    }
}

fn state() -> State {
    let session = Session::new(Identity::from_seed([7; 32]), None);
    State {
        status: Status::Online,
        channel: "lobby".into(),
        ..session.state().clone()
    }
}

fn chat(text: &str) -> Chat {
    Chat {
        channel: "lobby".into(),
        entry: Entry::Message {
            name: "3fa1c2d4".into(),
            text: text.into(),
            timestamp_ms: 0,
        },
    }
}

#[test]
fn connecting_and_leaving() {
    let mut tester = Tester::new(false);
    assert_eq!(tester.command(), None);
    tester.act(|window, cx| window.click("connect", cx));
    let connect = Command::Connect {
        server: "ws://here".into(),
        channel: "lobby".into(),
        alias: "Ann".into(),
        through: None,
        direct_voice: false,
    };
    assert_eq!(tester.command(), Some(connect.clone()));
    tester.update(Update::State(Box::new(state())));
    tester.act(|window, cx| window.click("disconnect", cx));
    assert_eq!(tester.command(), Some(Command::Disconnect));

    // News from the server just left does not bring it back.
    tester.update(Update::State(Box::new(state())));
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
    tester.update(Update::State(Box::new(offline)));
    tester.act(|window, cx| {
        window.input("later", cx);
        window.press("enter", cx);
    });
    assert_eq!(tester.command(), None);
    tester.update(Update::State(Box::new(state())));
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
    tester.update(Update::State(Box::new(talking)));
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
        let update = Update::Chat(chat(&format!("**message** {i}")));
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
    let owner = State {
        can_invite: true,
        ..state()
    };
    tester.update(Update::State(Box::new(owner.clone())));
    tester.act(|window, cx| window.click("members", cx));
    assert_eq!(tester.command(), Some(Command::WatchMembers(true)));
    tester.act(|window, cx| window.click("invite", cx));
    assert_eq!(tester.command(), Some(Command::Invite));

    let person = |user, is_owner| Person {
        user,
        name: "Bob".into(),
        is_owner,
        is_me: is_owner,
        present: false,
    };
    let invite = OpenInvite {
        code: "c0de".into(),
        link: "https://here/#invite=c0de".into(),
        expires_ms: 0,
    };
    let listed = State {
        invite: Some(invite.link.clone()),
        roster: Some(Roster {
            people: vec![person([1; 32], true), person([2; 32], false)],
            invites: vec![invite],
        }),
        ..owner
    };
    tester.update(Update::State(Box::new(listed)));
    tester.act(|window, cx| window.click("dismiss-invite", cx));
    assert_eq!(tester.command(), Some(Command::DismissInvite));
    tester.act(|window, cx| window.click(("cancel", 0_usize), cx));
    assert_eq!(tester.command(), Some(Command::CancelInvite("c0de".into())));
    tester.act(|window, cx| window.click(("remove", 1_usize), cx));
    assert_eq!(tester.command(), None, "it asks once more");
    tester.act(|window, cx| window.click(("remove", 1_usize), cx));
    assert_eq!(tester.command(), Some(Command::RemoveMember([2; 32])));

    tester.act(|window, cx| window.click(("channel", 1_usize), cx));
    assert_eq!(tester.command(), Some(Command::WatchMembers(false)));
    assert_eq!(tester.command(), Some(Command::Join("music".into())));
}
