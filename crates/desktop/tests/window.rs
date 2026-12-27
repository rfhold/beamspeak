//! Uses the window as a person would, without a screen.

use std::sync::Arc;

use beamspeak_core::{
    Chat, Direct, Earlier, Entry, Erase, Identity, Keep, Limit, MAX_TEXT_BYTES, OpenInvite, Person,
    Roster, Session, State, Status, Talk,
};
use beamspeak_desktop::{Command, Icons, Start, Update};
use beamspeak_tower::Layout;
use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use gpui_kit::test::TestWindowExt;
use gpui_kit::{AnyWindowHandle, App, HeadlessAppContext, SharedString, Window, px, size};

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
        self.commands.try_recv().ok()
    }
}

fn state() -> State {
    let session = Session::new(Identity::from_seed([7; 32]), None);
    State {
        server: HERE.into(),
        status: Status::Online,
        channel: "lobby".into(),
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
        },
        earlier: false,
    }
}

#[test]
fn connecting_and_leaving() {
    let mut tester = Tester::new(false);
    assert_eq!(tester.command(), None);
    tester.act(|window, cx| window.click("connect", cx));
    let connect = Command::Connect {
        server: HERE.into(),
        channel: "lobby".into(),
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
    let owner = State {
        can_invite: true,
        ..state()
    };
    tester.update(at(&owner));
    tester.act(|window, cx| window.click("members", cx));
    assert_eq!(tester.command(), Some(Command::WatchMembers(true)));
    tester.act(|window, cx| window.click("invite", cx));
    assert_eq!(tester.command(), Some(Command::Invite(1)));
    tester.act(|window, cx| {
        window.click("invited", cx);
        window.input("2", cx);
        window.click("invite", cx);
    });
    assert_eq!(tester.command(), Some(Command::Invite(21)));
    tester.act(|window, cx| window.click("invite", cx));
    assert_eq!(tester.command(), Some(Command::Invite(1)));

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
        people: 1,
    };
    let listed = State {
        invite: Some(invite.clone()),
        roster: Some(Roster {
            people: vec![person([1; 32], true), person([2; 32], false)],
            invites: vec![invite],
        }),
        ..owner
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

    tester.act(|window, cx| window.click(("channel", 1_usize), cx));
    assert_eq!(tester.command(), Some(Command::WatchMembers(false)));
    assert_eq!(tester.command(), Some(Command::Join("music".into())));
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
        channel: "lobby".into(),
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
    assert_eq!(tester.command(), Some(show(HERE)));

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
    let rows = blocking
        .groups()
        .iter()
        .map(|it| it.1.len() + 1)
        .sum::<usize>();
    let person = SharedString::from(format!("person-{}", rows + 1));
    tester.act(|window, cx| window.click(person, cx));
    for key in ["down", "down", "enter"] {
        tester.act(|window, cx| window.press(key, cx));
    }
    assert_eq!(tester.command(), Some(block(false)));
}
