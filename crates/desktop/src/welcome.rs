//! Asks which server to connect to.

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::Input;
use gpui_kit::component::{ActiveTheme, Disableable, Sizable, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{Context, FontWeight, div, px};

use crate::app::BeamSpeak;

const THROUGH: &str = "Another server to connect by way of, so that this one cannot \
                       see your IP address. Whoever runs it can read your messages.";
const DIRECT_VOICE: &str = "Only matters on servers that do not relay voice. \
                            There, others in voice can see your IP address.";

impl BeamSpeak {
    pub(crate) fn welcome(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let ready = !self.server.read(cx).value().trim().is_empty();
        let form = v_flex()
            .w(px(360.))
            .gap_3()
            .child(
                div()
                    .text_2xl()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("BeamSpeak"),
            )
            .child(
                div()
                    .pb_3()
                    .text_color(theme.muted_foreground)
                    .child("Talk and write with everyone on a server."),
            )
            .child(div().text_sm().child("Your name (optional)"))
            .child(Input::new(&self.alias).aria_label("Your name"))
            .child(div().text_sm().child("Server address or invite link"))
            .child(Input::new(&self.server).aria_label("Server address"))
            .child(div().text_sm().child("Through (optional)"))
            .child(Input::new(&self.through).aria_label("Through"))
            .child(
                div()
                    .pb_1()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(THROUGH),
            )
            .child(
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
            .child(
                Button::new("connect")
                    .primary()
                    .large()
                    .label("Connect")
                    .disabled(!ready)
                    .loading(self.connected)
                    .on_click(cx.listener(|this, _, window, cx| this.connect(window, cx))),
            )
            .children(self.problem.clone().map(|problem| {
                div()
                    .text_sm()
                    .text_color(theme.danger)
                    .child(format!("Cannot connect: {problem}"))
            }));
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .p_4()
            .child(form)
    }
}
