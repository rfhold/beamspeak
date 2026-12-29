//! Notifications and the sounds of calls. They have tasks of their own, because
//! browsers draw nothing while the page is hidden.

use std::cell::RefCell;
use std::rc::Rc;

use beamspeak_browser::{Engine, Notices, Ringer, is_attentive, on_attention};
use beamspeak_core::{Sound, State, Talk};
use bevy::prelude::*;
use tokio::sync::mpsc;
use wasm_bindgen_futures::spawn_local;

use crate::phone::{Chosen, look};

#[derive(Default)]
struct Desk {
    notices: Notices,
    ringer: Ringer,
}

impl Desk {
    fn follow(&mut self, voice: &State) {
        self.ringer.play(Sound::of(voice));
        self.notices.follow_calls(&voice.ringing, is_attentive());
    }
}

/// Takes alerts out of what the engine reports.
pub fn start(app: &mut App, engine: &mut Engine) {
    let (rest, talk) = mpsc::unbounded_channel();
    let mut chat = std::mem::replace(&mut engine.chat, talk);
    let (chosen, queue) = mpsc::unbounded_channel();
    app.insert_non_send(Chosen(queue));

    let desk = Rc::new(RefCell::new(Desk::default()));
    let remote = engine.remote();
    desk.borrow_mut().notices.on_open(move |_, scope| {
        remote.update(|client| look(client, scope));
        let _ = chosen.send(scope.into());
    });

    let alerts = desk.clone();
    spawn_local(async move {
        while let Some(talk) = chat.recv().await {
            match talk {
                Talk::Alert(alert) => alerts.borrow_mut().notices.alert(&alert),
                Talk::Calm(tag) => alerts.borrow_mut().notices.close(&tag),
                talk => drop(rest.send(talk)),
            }
        }
    });

    let (calls, mut voice) = (desk.clone(), engine.voice.clone());
    spawn_local(async move {
        while voice.changed().await.is_ok() {
            calls.borrow_mut().follow(&voice.borrow_and_update());
        }
    });

    let (remote, voice) = (engine.remote(), engine.voice.clone());
    let attend = move || {
        remote.update(|client| client.set_attentive(is_attentive()));
        desk.borrow_mut().follow(&voice.borrow());
    };
    attend();
    on_attention(attend);
}
