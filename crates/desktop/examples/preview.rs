//! Draws the window with made-up content into PNG files, without a screen.

use std::path::Path;
use std::sync::Arc;

use beamspeak_core::{
    Allowed, Attachment, Channel, ChannelAccess, Chat, Contact, Contacts, Direct, Entry, FileState,
    Identity, Inviting, Keep, Limit, Loaded, Member, OpenInvite, Person, Preview, Roster, Rules,
    Sending, Session, Share, ShareKind, ShareSize, State, Status, StoredFile, Talk,
};
use beamspeak_desktop::{Icons, Start, Update};
use beamspeak_native::{Image, Pictures};
use beamspeak_tower::Layout;
use futures_channel::mpsc::unbounded;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    AnyWindowHandle, ClipboardEntry, ClipboardItem, ExternalPaths, HeadlessAppContext, px, size,
};
use tokio::sync::watch;

const HOME: &str = "ws://127.0.0.1:8080";
const THERE: &str = "wss://b";

const CHAT: [(&str, &str); 8] = [
    (
        "3fa1c2d4",
        "Morning! Does the **new build** work for everyone?",
    ),
    (
        "3fa1c2d4",
        "Steps I tried:\n\n1. joined `#lobby`\n2. muted, *unmuted*\n3. pulled the network cable",
    ),
    (
        "c91e07ab",
        "Works here. This is the part that changed:\n\n```rust\nlet gains = session.gains();\nmixer.set_gains(link, gains);\n```",
    ),
    (
        "c91e07ab",
        "> pulled the network cable\n\nBrave. See [the notes](https://example.com).",
    ),
    (
        "7bd05e11",
        "| Client | Voice |\n| --- | --- |\n| desktop | yes |\n| browser | yes |",
    ),
    (
        "7bd05e11",
        "![tracker](https://example.com/pixel.png) <img src=x onerror=alert(1)> ~~old~~",
    ),
    ("c91e07ab", "Can @robin/helper take a look, or @Zoe?"),
    ("c91e07ab", "And **@robin**, `@robin` is you."),
];

fn main() -> gpui_kit::Result<()> {
    let folder = std::env::args().nth(1).unwrap_or("target/preview".into());
    std::fs::create_dir_all(&folder)?;
    let state = state();
    let quiet = State {
        in_voice: false,
        speaking: false,
        audio: String::new(),
        ..state.clone()
    };
    let elsewhere = State {
        server: THERE.into(),
        in_voice: false,
        needs_invite: true,
        status: Status::Refused("you need an invite to this server".into()),
        ..state.clone()
    };
    let share = |number, sharer: &str, kind, watching| Share {
        number,
        sharer: sharer.into(),
        place: None,
        kind,
        sound: false,
        watching,
        watchers: Vec::new(),
    };
    let own = Share {
        place: Some(0),
        watchers: vec!["3fa1c2d4".into()],
        ..share(4, "", ShareKind::Screen, None)
    };
    let sharing = State {
        can_share: true,
        shares: vec![
            share(1, "3fa1c2d4", ShareKind::Window, Some(ShareSize::Full)),
            share(2, "c91e07ab", ShareKind::Camera, Some(ShareSize::Small)),
            share(3, "c91e07ab", ShareKind::Screen, None),
            own,
        ],
        ..state.clone()
    };
    let offline = State {
        status: Status::Offline("connection lost".into()),
        members: Default::default(),
        ..quiet.clone()
    };
    let person = |user: u8, name: &str| Person {
        user: [user; 32],
        name: name.into(),
        is_owner: user == 0,
        is_me: user == 0,
        ..Default::default()
    };
    let invite = |code: &str, expires_ms, people| OpenInvite {
        code: code.into(),
        link: format!("https://example.com/#invite={code}"),
        expires_ms,
        people,
        ..Default::default()
    };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
    let week = now.as_millis() as u64 + 7 * 24 * 60 * 60 * 1000;
    let invites = vec![invite("5b1c09d7e2", week, 12), invite("a94f7e03bb", 1, 1)];
    let owner = State {
        can_invite: true,
        can_manage: true,
        is_owner: true,
        invite: Some(invites[0].clone()),
        roster: Some(Roster {
            people: vec![person(0, "Robin"), person(1, "Ann"), person(2, "Zoe")],
            invites: invites.clone(),
            inviting: Inviting::Selected([[1; 32]].into()),
        }),
        rules: Some(Rules {
            sharing: Allowed::Members,
            files: Allowed::Everyone,
            file_space: 5 << 30,
            file_space_used: 1_234_567_890,
        }),
        ..state.clone()
    };
    let access = State {
        invite: None,
        access: Some(ChannelAccess {
            name: "lobby".into(),
            private: true,
            inviting: Inviting::Selected([[2; 32]].into()),
            people: vec![person(2, "Zoe")],
            invites: invites[1..].to_vec(),
        }),
        ..owner.clone()
    };
    let contact = |user: u8, handle: &str, online| Contact {
        account: [user; 32],
        handle: handle.into(),
        online,
    };
    let contacts = State {
        channel: String::new(),
        accounts: "https://accounts.example.com".into(),
        contacts: Contacts {
            known: true,
            people: vec![contact(1, "Ann", true), contact(2, "Zoe", false)],
            asking: vec![contact(3, "Zack", false)],
            asked: vec![contact(4, "Kim", false)],
            link: "https://accounts.example.com/#contact=0123456789".into(),
            shares_status: true,
            ..Default::default()
        },
        tip: Some("@Eve is not one of your contacts".into()),
        ..quiet.clone()
    };
    let invited = State {
        channel: String::new(),
        channels: Vec::new(),
        has_directs: false,
        status: Status::Refused("accept the invite first".into()),
        preview: Some(Preview {
            code: "ch-1".into(),
            channel: "den".into(),
            history: false,
            known: false,
            guest: true,
        }),
        ..quiet.clone()
    };
    let there = State {
        server: THERE.into(),
        ..state.clone()
    };
    let files = State {
        file_limit: 25 << 20,
        sending: vec![Sending {
            id: 1,
            name: "holiday.mp4".into(),
            percent: 40,
        }],
        ..state.clone()
    };
    for (name, width, state) in [
        ("welcome", 1080., None),
        ("voice", 1080., Some(state.clone())),
        ("quiet", 1080., Some(quiet)),
        ("limits", 1080., Some(state.clone())),
        ("reporting", 1080., Some(state.clone())),
        ("options", 1080., Some(state.clone())),
        ("mentions", 1080., Some(state.clone())),
        ("files", 1080., Some(files.clone())),
        ("viewer", 1080., Some(files)),
        ("private", 1080., Some(state.clone())),
        ("contacts", 1080., Some(contacts)),
        ("invited", 1080., Some(invited)),
        ("access", 1080., Some(access)),
        ("offline", 640., Some(offline)),
        ("members", 1080., Some(owner.clone())),
        (
            "inviting",
            1080.,
            Some(State {
                invite: None,
                ..owner.clone()
            }),
        ),
        ("elsewhere", 1080., Some(elsewhere)),
        ("sharing", 1080., Some(sharing.clone())),
        ("sharing-narrow", 480., Some(sharing.clone())),
        ("sharing-filled", 1080., Some(sharing)),
        ("moving", 1080., Some(there)),
        ("servers", 1080., Some(owner)),
    ] {
        draw(
            &Path::new(&folder).join(name).with_extension("png"),
            width,
            state,
        )?;
    }
    Ok(())
}

fn state() -> State {
    let session = Session::new(Identity::from_seed([7; 32]), None);
    let member = |name: &str, in_voice, speaking| Member {
        name: name.into(),
        handle: name.into(),
        in_voice,
        speaking,
        ..Default::default()
    };
    let members = [
        member("3fa1c2d4", true, true),
        member("c91e07ab", true, false),
        member("7bd05e11", false, false),
    ];
    State {
        server: HOME.into(),
        status: Status::Online,
        channel: "lobby".into(),
        handle: "Robin".into(),
        channels: [
            ("lobby", false),
            ("general", false),
            ("music", false),
            ("den", true),
        ]
        .map(|(name, private)| Channel {
            name: name.into(),
            private,
            ..Default::default()
        })
        .into(),
        mentioned: ["music".to_string()].into(),
        writers: ["Zoe", "Robin/helper", "Zack"].map(String::from).into(),
        has_directs: true,
        directs: [
            ("direct/1", "Ann", 0, false),
            ("direct/2", "Zoe", 1, false),
            ("direct/3", "Robin/helper", 0, true),
        ]
        .map(|(scope, person, newest, talking)| {
            let people = vec![person.to_string()];
            let direct = Direct {
                talking: if talking { people.clone() } else { Vec::new() },
                people,
                newest,
                ..Default::default()
            };
            (scope.to_string(), direct)
        })
        .into(),
        in_voice: true,
        speaking: true,
        audio: "microphone live".into(),
        keep: Some(Keep {
            limit: Limit::CHOICES[2],
            writable: true,
            settled: true,
        }),
        members: members.map(|m| (m.name.clone(), m)).into(),
        ..session.state().clone()
    }
}

/// A made-up evening at the sea, as a PNG file.
fn picture(width: u32, height: u32) -> gpui_kit::Result<Vec<u8>> {
    let picture = image::RgbImage::from_fn(width, height, |x, y| {
        let (x, y) = (x as f32 / width as f32, y as f32 / height as f32);
        let sun = (x - 0.7).hypot((y - 0.5) * 0.75) < 0.09;
        let color = match y < 0.6 {
            true if sun => [255., 236., 170.],
            true => [60. + 300. * y, 80. + 130. * y, 150. - 40. * y],
            false => [30., 70. + 40. * (60. * y).sin(), 110.],
        };
        image::Rgb(color.map(|it| it as u8))
    });
    let mut data = std::io::Cursor::new(Vec::new());
    picture.write_to(&mut data, image::ImageFormat::Png)?;
    Ok(data.into_inner())
}

/// Stripes, blue above and red below, to see that no colors are swapped.
fn shared(width: usize, height: usize) -> Image {
    let pixel = |at| match (at / width, at % width) {
        (_, x) if x / 40 % 4 == 0 => [240, 240, 240, 255],
        (y, _) if y < height / 2 => [200, 80, 30, 255],
        _ => [40, 30, 200, 255],
    };
    Image {
        width,
        height,
        pixels: (0..width * height).flat_map(pixel).collect(),
    }
}

fn files(server: &str) -> Vec<Attachment> {
    let file = |id, name: &str, media_type: &str, size| {
        let mut content = StoredFile::default();
        (content.id, content.size) = ([id; 16], size);
        Attachment {
            server: server.into(),
            scope: "lobby".into(),
            content,
            name: name.into(),
            media_type: media_type.into(),
            ..Default::default()
        }
    };
    let sea = Attachment {
        width: 1600,
        height: 1200,
        ..file(1, "sea.jpg", "image/jpeg", 200_000)
    };
    let film = Attachment {
        duration_ms: 83_000,
        ..file(3, "waves.mp4", "video/mp4", 9_300_000)
    };
    vec![
        sea,
        film,
        file(4, "travel plans.pdf", "application/pdf", 482_000),
    ]
}

fn draw(path: &Path, width: f32, state: Option<State>) -> gpui_kit::Result<()> {
    let platform = gpui_kit::platform::current_platform(true);
    let mut cx = HeadlessAppContext::with_platform(
        platform.text_system(),
        Arc::new(Icons),
        gpui_kit::platform::current_headless_renderer,
    );
    let (commands, _commands) = unbounded();
    let (updates, receiver) = unbounded();
    let start = Start {
        server: HOME.into(),
        recent: vec![HOME.into(), "wss://bool.example.com".into()],
        alias: String::new(),
        connect: state.is_some(),
        direct_voice: false,
        has_3d: true,
        keep_running: true,
    };
    cx.update(|cx| beamspeak_desktop::open(cx, start, commands, receiver));
    cx.run_until_parked();
    let managing = state.as_ref().is_some_and(|state| state.roster.is_some());
    let server = state.as_ref().map(|state| state.server.clone());
    let server = server.unwrap_or_default();
    if let Some(state) = state {
        let mut layout = Layout::default();
        for (name, url) in [
            ("Private", HOME),
            ("Think Tank", THERE),
            ("Public", "wss://c"),
        ] {
            layout.add(name, url)?;
        }
        let _ = updates.unbounded_send(Update::Servers(layout, true));
        let voice = State {
            server: HOME.into(),
            ..state.clone()
        };
        let mut channel = "lobby";
        let phone = path.ends_with("private.png").then(|| {
            channel = "direct/1";
            let mut phone = state.clone();
            phone.channel = channel.into();
            phone.in_voice = false;
            phone.members.clear();
            Box::new(phone)
        });
        let _ = updates.unbounded_send(Update::State(Box::new(state), Box::new(voice)));
        let _ = updates.unbounded_send(Update::Phone(phone));
        for (index, (name, text)) in (0..).zip(CHAT) {
            let entry = Entry::Message {
                name: name.into(),
                text: text.into(),
                timestamp_ms: 1_800_000_000_000 + index * 60_000,
                mentions: text.contains("**@robin").then(|| "Robin".into()),
                number: 1,
                user: [1; 32],
                missed_call: false,
                files: Vec::new(),
            };
            let channel = channel.into();
            let server = server.clone();
            let _ = updates.unbounded_send(Update::Talk(Talk::Chat(Chat {
                server,
                channel,
                entry,
                earlier: false,
            })));
        }
        if path.ends_with("files.png") || path.ends_with("viewer.png") {
            let _ = updates.unbounded_send(Update::Talk(Talk::Chat(Chat {
                server: server.clone(),
                channel: channel.into(),
                entry: Entry::Message {
                    name: "3fa1c2d4".into(),
                    text: "From last night:".into(),
                    timestamp_ms: 1_800_000_600_000,
                    mentions: None,
                    number: 1,
                    user: [1; 32],
                    missed_call: false,
                    files: files(&server),
                },
                earlier: false,
            })));
        }
    }
    cx.run_until_parked();
    let window: AnyWindowHandle = cx.update(|cx| cx.windows()[0]);
    cx.update_window(window, |_, window, cx| {
        window.resize(size(px(width), px(720.)));
        window.bounds_changed(cx);
    })?;
    if path.ends_with("limits.png") {
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| window.click("keep", cx))?;
    }
    if path.ends_with("options.png") || path.ends_with("reporting.png") {
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.click("options-7", cx);
            window.render_frame(cx);
            if path.ends_with("reporting.png") {
                window.press("down", cx);
                window.press("down", cx);
                window.press("enter", cx);
            }
        })?;
    }
    if path.ends_with("moving.png") {
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.click("move-home", cx)
        })?;
    }
    if path.ends_with("mentions.png") {
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.input("ask @z", cx)
        })?;
    }
    if path.ends_with("files.png") || path.ends_with("viewer.png") {
        let folder = std::env::temp_dir().join("beamspeak-preview");
        std::fs::create_dir_all(&folder)?;
        let (sea, notes) = (folder.join("beach.png"), folder.join("notes.txt"));
        std::fs::write(&sea, picture(640, 480)?)?;
        std::fs::write(&notes, "Bring towels")?;
        cx.run_until_parked();
        // Only what was asked for is taken.
        cx.update_window(window, |_, window, cx| window.render_frame(cx))?;
        let _ = updates.unbounded_send(Update::Talk(Talk::File(Loaded {
            id: [1; 16],
            state: FileState::Here(Arc::new(picture(1600, 1200)?)),
        })));
        cx.run_until_parked();
        for path in [sea, notes] {
            cx.update_window(window, |_, window, cx| {
                let entry =
                    ClipboardEntry::ExternalPaths(ExternalPaths([path].into_iter().collect()));
                cx.write_to_clipboard(ClipboardItem {
                    entries: vec![entry],
                });
                window.press("secondary-v", cx);
            })?;
            cx.run_until_parked();
        }
        if path.ends_with("viewer.png") {
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                window.click(format!("picture-{}", "01".repeat(16)), cx);
            })?;
        }
        std::fs::remove_dir_all(&folder)?;
    }
    let mut pictures = Pictures::default();
    if path.to_string_lossy().contains("sharing") {
        let image = Arc::new(shared(1280, 720));
        pictures.others = [(1, image.clone()), (2, image.clone())].into();
        pictures.own = [(0, image)].into();
    }
    // Has to live for as long as they are to be seen.
    let (shown, receiver) = watch::channel(Pictures::default());
    let _ = updates.unbounded_send(Update::Pictures(receiver));
    cx.run_until_parked();
    shown.send_replace(pictures);
    if path.ends_with("sharing-filled.png") {
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.click(("fill", 1_usize), cx);
        })?;
    }
    if managing {
        let page = match path.file_stem().and_then(|it| it.to_str()) {
            Some("servers") => "servers",
            Some("access") => "access",
            _ => "members",
        };
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| window.click(page, cx))?;
    }
    for _ in 0..4 {
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        })?;
    }
    cx.capture_screenshot(window)?.save(path)?;
    println!("{}", path.display());
    Ok(())
}
