//! Asks which server to connect to.

use beamspeak_core::parse_server;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::Input;
use gpui_kit::component::{ActiveTheme, Disableable, IconNamed, Sizable, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{Context, Div, TestSupportExt, div, px, svg};

use crate::app::BeamSpeak;
use crate::assets::Glyph;
use crate::sidebar::place;
use crate::theme::you;

const DIRECT_VOICE: &str = "Only matters on servers that do not relay voice. \
                            There, others in voice can see your IP address.";

fn page(name: &'static str, url: &'static str) -> impl IntoElement {
    div()
        .id(name)
        .cursor_pointer()
        .underline()
        .child(name)
        .on_click(move |_, _, cx| cx.open_url(url))
}

impl BeamSpeak {
    pub(crate) fn welcome(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let options = self.options.then(|| self.options(cx));
        let theme = cx.theme();
        let (server, invite) = parse_server(&self.inputs.server.read(cx).value());
        let host = server.split("://").last().unwrap_or_default();
        let (destination, action) = match invite {
            Some(_) => (format!("You are invited to {host}."), "Accept invite"),
            None => (
                "Talk and write with everyone on a server.".into(),
                "Connect",
            ),
        };
        let form = v_flex()
            .w(px(360.))
            .gap_3()
            .child(
                svg()
                    .path(Glyph::Wordmark.path())
                    .w(px(318.))
                    .h(px(42.))
                    .mb_3()
                    .text_color(you()),
            )
            .child(
                div()
                    .pb_3()
                    .text_color(theme.muted_foreground)
                    .child(destination),
            )
            .child(div().text_sm().child("Your name (optional)"))
            .child(Input::new(&self.inputs.alias).aria_label("Your name"))
            .child(div().text_sm().child("Server address or invite link"))
            .child(Input::new(&self.inputs.server).aria_label("Server address"))
            .child(
                Button::new("options")
                    .ghost()
                    .small()
                    .label(if self.options {
                        "Fewer options"
                    } else {
                        "More options"
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.options = !this.options;
                        cx.notify();
                    })),
            )
            .children(options)
            .child(
                Button::new("connect")
                    .primary()
                    .large()
                    .label(if self.problem.is_some() && invite.is_none() {
                        "Retry connection"
                    } else {
                        action
                    })
                    .disabled(host.is_empty())
                    .loading(self.connected)
                    .on_click(cx.listener(|this, _, window, cx| this.connect(window, cx))),
            )
            .children(self.problem.clone().map(|problem| {
                div()
                    .text_sm()
                    .text_color(theme.danger)
                    .child(format!("Cannot connect: {problem}"))
            }))
            .child(
                v_flex()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("By connecting you agree to the terms, which do not tolerate abuse.")
                    .child(
                        h_flex()
                            .gap_3()
                            .child(page("Terms", "https://beamspeak.io/terms.html"))
                            .child(page("Privacy", "https://beamspeak.io/privacy.html")),
                    ),
            )
            .children(self.recent(cx));
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .p_4()
            .child(form)
    }

    /// A way back to other servers, if there were any.
    fn recent(&self, cx: &mut Context<Self>) -> Option<Div> {
        if self.connected || self.recent.len() < 2 {
            return None;
        }
        let servers = self.recent.iter().enumerate().map(|(index, server)| {
            let host = server.split("://").last().unwrap_or_default();
            let server = server.clone();
            place(("recent", index), Glyph::Server, host, false, cx)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.connect_to(&server, window, cx);
                }))
                .test_support()
        });
        let servers: Vec<_> = servers.collect();
        let heading = div().pb_1().text_sm().child("Recent servers");
        Some(v_flex().pt_3().gap_0p5().child(heading).children(servers))
    }

    /// What few people need.
    fn options(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        v_flex().gap_3().child(
            v_flex()
                .pb_1()
                .gap_2()
                .child(
                    Checkbox::new("direct-voice")
                        .label("Allow direct voice")
                        .checked(self.direct_voice)
                        .on_click(cx.listener(|this, checked, _, cx| {
                            this.direct_voice = *checked;
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(DIRECT_VOICE),
                ),
        )
    }
}
