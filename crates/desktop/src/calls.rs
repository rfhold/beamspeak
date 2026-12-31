//! Calls that ring, and notifications outside of the window.

use beamspeak_core::{Alert, Ring, State, is_direct};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, Icon, Sizable, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    Context, Div, SystemNotification, SystemNotificationAction, SystemNotificationResponse, Window,
    div, px,
};

use crate::Command;
use crate::app::{BeamSpeak, View};
use crate::assets::Glyph;
use crate::theme::{bright, you};

const ANSWER: &str = "answer";
const DECLINE: &str = "decline";
const CALL: &str = "call ";
const QUIT: &str = "quit";
/// Says that the client goes on without a window.
pub const RUNNING: &str = "running";

fn action(id: &'static str, label: &'static str) -> SystemNotificationAction {
    SystemNotificationAction {
        id: id.into(),
        label: label.into(),
    }
}

fn tag(ring: &Ring) -> String {
    format!("{CALL}{}", ring.id)
}

impl BeamSpeak {
    /// Those that the user can answer, whatever else is in view.
    pub(crate) fn calls(&self, voice: &State, cx: &mut Context<Self>) -> Vec<Div> {
        let (border, muted) = (cx.theme().border, cx.theme().muted_foreground);
        let calls = voice.ringing.iter().enumerate();
        let calls = calls.map(|(index, ring)| {
            let place = (ring.server.clone(), ring.scope.clone());
            let declined = place.clone();
            let note = "If you answer, you leave the voice that you are in";
            h_flex()
                .flex_none()
                .px_5()
                .py_2()
                .gap_3()
                .bg(you().opacity(0.1))
                .border_b_1()
                .border_color(border)
                .child(Icon::new(Glyph::Call).text_color(you()))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().text_color(bright()).child(ring.title()))
                        .when(voice.in_voice, |it| {
                            it.child(div().text_sm().text_color(muted).child(note))
                        }),
                )
                .child(
                    Button::new(("decline", index))
                        .small()
                        .icon(Glyph::HangUp)
                        .label("Decline")
                        .on_click(cx.listener(move |this, _, _, _| {
                            this.decline(declined.clone());
                        })),
                )
                .child(
                    Button::new(("answer", index))
                        .primary()
                        .small()
                        .icon(Glyph::Call)
                        .label("Answer")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.answer(place.clone(), cx);
                        })),
                )
        });
        calls.collect()
    }

    /// Turns notifications of what is in view on and off. Only people with a
    /// name can.
    pub(crate) fn silence_button(&self, main: &State, cx: &mut Context<Self>) -> Option<Button> {
        let scope = self.in_view()?.channel.clone();
        if !main.has_directs || scope.is_empty() {
            return None;
        }
        let is_silent = main.silenced.contains(&scope);
        let (glyph, label) = match is_silent {
            true => (Glyph::BellOff, "Turn notifications on here"),
            false => (Glyph::Bell, "Turn notifications off here"),
        };
        let button = Button::new("silence")
            .ghost()
            .small()
            .icon(Icon::new(glyph).size(px(16.)))
            .tooltip(label)
            .accessibility_label(label)
            .on_click(cx.listener(move |this, _, _, _| {
                let scope = scope.clone();
                this.send(Command::Silence(scope, !is_silent));
            }));
        Some(button)
    }

    fn answer(&mut self, (server, scope): (String, String), cx: &mut Context<Self>) {
        self.turn_to(View::Chat, cx);
        self.send(Command::Answer { server, scope });
    }

    fn decline(&self, (server, scope): (String, String)) {
        self.send(Command::Decline { server, scope });
    }

    /// Goes to a channel or private conversation, or to the user's contacts.
    pub(crate) fn go_to(&mut self, server: &str, scope: &str, cx: &mut Context<Self>) {
        if scope.is_empty() {
            return self.turn_to(View::Contacts, cx);
        }
        if !is_direct(scope) {
            self.turn_to(View::Chat, cx);
            return self.send(Command::Show {
                server: server.into(),
                channel: scope.into(),
            });
        }
        if self.state.as_ref().is_some_and(|it| it.server != server) {
            self.show(server, cx);
        }
        self.show_direct(scope, cx);
    }

    /// Whether the user looks at the window changed.
    pub(crate) fn attend(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.attentive = window.is_window_active();
        self.send(Command::Attend(self.attentive));
        self.follow_calls(cx);
    }

    /// Has the system show the calls that ring now, and no others any more.
    pub(crate) fn follow_calls(&mut self, cx: &mut Context<Self>) {
        let ringing = self.voice.as_ref().map(|it| it.ringing.clone());
        let ringing = ringing.unwrap_or_default();
        let over = self.notices.keys().filter(|it| it.starts_with(CALL));
        let over = over.filter(|it| !ringing.iter().any(|ring| tag(ring) == **it));
        for tag in over.cloned().collect::<Vec<_>>() {
            self.calm(&tag, cx);
        }
        for ring in ringing.iter().filter(|it| !it.quiet) {
            if self.attentive || self.notices.contains_key(&tag(ring)) {
                continue;
            }
            let alert = Alert {
                tag: tag(ring),
                server: ring.server.clone(),
                scope: ring.scope.clone(),
                title: ring.title(),
                body: String::new(),
            };
            let actions = vec![action(ANSWER, "Answer"), action(DECLINE, "Decline")];
            self.post(alert, actions, cx);
        }
    }

    /// Or the user might not know, above all while others can hear them.
    pub(crate) fn tell_of_running(&mut self, cx: &mut Context<Self>) {
        let title = match &self.voice {
            Some(voice) if voice.sharing().next().is_some() => {
                "BeamSpeak keeps running, and you still share something"
            }
            Some(voice) if voice.in_voice => "BeamSpeak keeps running, and you are still in voice",
            _ => "BeamSpeak keeps running",
        };
        let alert = Alert {
            tag: RUNNING.into(),
            server: String::new(),
            scope: String::new(),
            title: title.into(),
            body: "Start it again to show the window.".into(),
        };
        self.post(alert, vec![action(QUIT, "Quit")], cx);
    }

    pub(crate) fn alert(&mut self, alert: Alert, cx: &mut Context<Self>) {
        self.post(alert, Vec::new(), cx);
    }

    fn post(
        &mut self,
        alert: Alert,
        actions: Vec<SystemNotificationAction>,
        cx: &mut Context<Self>,
    ) {
        if !self.notifications && alert.tag != RUNNING {
            return;
        }
        cx.show_system_notification(SystemNotification {
            tag: alert.tag.clone().into(),
            title: alert.title.into(),
            body: alert.body.into(),
            actions,
        });
        self.notices.insert(alert.tag, (alert.server, alert.scope));
    }

    pub(crate) fn calm(&mut self, tag: &str, cx: &mut Context<Self>) {
        if self.notices.remove(tag).is_some() {
            cx.dismiss_system_notification(tag).detach();
        }
    }

    pub(crate) fn calm_all(&mut self, cx: &mut Context<Self>) {
        for (tag, _) in std::mem::take(&mut self.notices) {
            cx.dismiss_system_notification(&tag).detach();
        }
    }

    /// The user clicked on a notification. Returns whether to show the window.
    pub(crate) fn respond(
        &mut self,
        response: &SystemNotificationResponse,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(place) = self.notices.get(&*response.tag).cloned() else {
            return false;
        };
        match response.action_id.as_deref() {
            Some(QUIT) => cx.quit(),
            Some(DECLINE) => self.decline(place),
            Some(ANSWER) => {
                self.answer(place, cx);
                return true;
            }
            _ => {
                if response.tag != RUNNING {
                    self.go_to(&place.0, &place.1, cx);
                }
                return true;
            }
        }
        false
    }
}
