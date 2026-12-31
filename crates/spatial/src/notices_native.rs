//! Notifications of the system. They have a thread of their own, because nothing
//! may be drawn while the window is hidden.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use beamspeak_core::{Alert, Ring, State, Talk};
use beamspeak_native::{Engine, Remote};
use bevy::prelude::*;
use notify_rust::{Notification, NotificationResponse, Timeout};
use tokio::sync::{mpsc, oneshot, watch};

use crate::phone::{Chosen, look};

const CALL: &str = "call ";
// Some systems give back the label instead of the name, so they are the same.
const ANSWER: &str = "Answer";
const DECLINE: &str = "Decline";

static ENABLED: AtomicBool = AtomicBool::new(true);

#[derive(Resource)]
pub struct Settings(pub beamspeak_native::cli::ClientArgs);

pub fn enable(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// Windows shows notifications only of programs that it knows by such a name.
#[cfg(target_os = "windows")]
const APP: &str = "io.beamspeak";

/// Whether the user looks at the window.
#[derive(Resource)]
struct Attentive(watch::Sender<bool>);

/// Takes alerts out of what the engine reports.
pub fn start(app: &mut App, engine: &mut Engine) {
    #[cfg(target_os = "windows")]
    if let Err(err) = windows_registry::CURRENT_USER
        .create(format!(r"Software\Classes\AppUserModelId\{APP}"))
        .and_then(|key| key.set_string("DisplayName", "BeamSpeak"))
    {
        eprintln!("notifications may not appear: {err}");
    }
    let (rest, talk) = mpsc::unbounded_channel();
    let chat = std::mem::replace(&mut engine.chat, talk);
    let (chosen, queue) = mpsc::unbounded_channel();
    let (attentive, is_attentive) = watch::channel(true);
    let notices = Notices {
        remote: engine.remote(),
        chosen,
        shown: HashMap::new(),
    };
    let voice = engine.voice.clone();
    std::thread::spawn(move || {
        futures_lite::future::block_on(notices.run(chat, rest, voice, is_attentive));
    });
    app.insert_non_send(Chosen(queue))
        .insert_resource(Attentive(attentive))
        .add_systems(Update, attend);
}

/// Messages count as read only while the user looks at them.
fn attend(
    windows: Query<&Window>,
    client: NonSend<crate::world::Client>,
    attentive: Res<Attentive>,
) {
    let now = windows.iter().any(|it| it.focused);
    if attentive.0.send_if_modified(|it| {
        *it != now && {
            *it = now;
            true
        }
    }) {
        client.0.update(move |client| client.set_attentive(now));
    }
}

struct Notices {
    remote: Remote,
    chosen: mpsc::UnboundedSender<String>,
    /// By tag. Dropping one closes the notification where that is possible.
    shown: HashMap<String, oneshot::Sender<()>>,
}

impl Notices {
    async fn run(
        mut self,
        mut chat: mpsc::UnboundedReceiver<Talk>,
        rest: mpsc::UnboundedSender<Talk>,
        mut voice: watch::Receiver<State>,
        mut attentive: watch::Receiver<bool>,
    ) {
        loop {
            tokio::select! {
                talk = chat.recv() => match talk {
                    None => return,
                    Some(Talk::Alert(alert)) => self.alert(alert),
                    Some(Talk::Calm(tag)) => drop(self.shown.remove(&tag)),
                    Some(talk) => drop(rest.send(talk)),
                },
                Ok(()) = voice.changed() => {}
                Ok(()) = attentive.changed() => {}
            }
            let ringing = voice.borrow_and_update().ringing.clone();
            let is_attentive = *attentive.borrow_and_update();
            self.follow_calls(&ringing, is_attentive);
        }
    }

    fn alert(&mut self, alert: Alert) {
        let mut notice = notice(&alert.title, &alert.body);
        if cfg!(target_os = "linux") {
            // Or a click does nothing.
            notice.action("default", "Open");
        }
        self.show(alert.tag, (alert.server, alert.scope), notice);
    }

    /// Shows these calls, and no others any more.
    fn follow_calls(&mut self, ringing: &[Ring], is_attentive: bool) {
        let tag = |ring: &Ring| format!("{CALL}{}", ring.id);
        self.shown.retain(|shown, _| {
            !shown.starts_with(CALL) || ringing.iter().any(|it| tag(it) == *shown)
        });
        for ring in ringing.iter().filter(|it| !it.quiet && !is_attentive) {
            let tag = tag(ring);
            if self.shown.contains_key(&tag) {
                continue;
            }
            let mut notice = notice(&ring.title(), "");
            notice.action(ANSWER, ANSWER).action(DECLINE, DECLINE);
            notice.timeout(Timeout::Milliseconds(time_left(ring)));
            self.show(tag, (ring.server.clone(), ring.scope.clone()), notice);
        }
    }

    fn show(&mut self, tag: String, (server, scope): (String, String), notice: Notification) {
        if !enabled() {
            return;
        }
        let (close, closed) = oneshot::channel();
        self.shown.insert(tag, close);
        let (remote, chosen) = (self.remote.clone(), self.chosen.clone());
        let respond = move |response: &NotificationResponse| {
            let (server, scope) = (server.clone(), scope.clone());
            let place = scope.clone();
            match response {
                NotificationResponse::Default => remote.update(move |it| look(it, &scope)),
                NotificationResponse::Action(it) if it == ANSWER => {
                    remote.update(move |it| it.answer(&server, &scope));
                }
                NotificationResponse::Action(it) if it == DECLINE => {
                    return remote.update(move |it| it.decline(&server, &scope));
                }
                _ => return,
            }
            let _ = chosen.send(place);
        };
        // Waiting for the user blocks.
        std::thread::spawn(move || {
            if let Err(err) = present(&notice, closed, respond) {
                eprintln!("cannot show a notification: {err}");
            }
        });
    }
}

fn notice(title: &str, body: &str) -> Notification {
    let mut notice = Notification::new();
    notice.appname("BeamSpeak").summary(title);
    if cfg!(target_os = "linux") {
        // It may be read as markup there.
        let body = body.replace('&', "&amp;").replace('<', "&lt;");
        notice.body(&body.replace('>', "&gt;"));
    } else {
        notice.body(body);
    }
    #[cfg(target_os = "windows")]
    notice.app_id(APP);
    notice
}

/// In milliseconds, by the clock of the server, which may be off.
fn time_left(ring: &Ring) -> u32 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let now = now.map_or(0, |it| it.as_millis() as i64);
    (ring.expires_ms - now).clamp(5_000, 60_000) as u32
}

/// Returns when the notification is gone.
#[cfg(all(unix, not(target_os = "macos")))]
fn present(
    notice: &Notification,
    closed: oneshot::Receiver<()>,
    respond: impl FnOnce(&NotificationResponse),
) -> notify_rust::error::Result<()> {
    use futures_lite::future::{block_on, or};
    block_on(async {
        let shown = notice.show_async().await?;
        let answered = async {
            shown.wait_for_action_async(respond).await;
            false
        };
        let is_over = async {
            let _ = closed.await;
            true
        };
        if or(answered, is_over).await {
            shown.close_async().await;
        }
        Ok(())
    })
}

/// These cannot be closed from here.
#[cfg(not(all(unix, not(target_os = "macos"))))]
fn present(
    notice: &Notification,
    _closed: oneshot::Receiver<()>,
    respond: impl FnOnce(&NotificationResponse),
) -> notify_rust::error::Result<()> {
    notice.show()?.wait_for_response(respond)
}
