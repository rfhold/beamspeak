//! Where you are, where you can go, and your own voice.

use beamspeak_core::{State, Status};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::Input;
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{ActiveTheme, Disableable, Icon, Selectable, Sizable, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Div, ElementId, FontWeight, Stateful, TestSupportExt, div, px};

use crate::app::BeamSpeak;
use crate::assets::Glyph;
use crate::dots::activity;
use crate::people::avatar;
use crate::theme::{bright, lit, you};

impl BeamSpeak {
    pub(crate) fn sidebar(
        &self,
        state: &State,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        v_flex()
            .w(px(240.))
            .flex_none()
            .h_full()
            .bg(cx.theme().sidebar)
            .border_r_1()
            .border_color(cx.theme().border)
            .child(self.server_heading(state, cx))
            .child(self.channel_list(state, cx))
            .children(self.members_link(state, cx).map(|link| {
                let line = div().flex_none().p_2().border_t_1();
                line.border_color(cx.theme().border).child(link)
            }))
            .child(self.voice_panel(state, cx))
    }

    fn server_heading(&self, state: &State, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let address = self.server.read(cx).value();
        let host = address.trim().split("://").last().unwrap_or_default();
        // An invite link has more.
        let host = host.split('/').next().unwrap_or_default();
        let color = match state.status {
            Status::Online => theme.success,
            Status::Connecting | Status::Offline(_) | Status::SignIn(_) => theme.muted_foreground,
            Status::Refused(_) => theme.danger,
        };
        h_flex()
            .h(px(60.))
            .flex_none()
            .pl_4()
            .pr_2()
            .border_b_1()
            .border_color(theme.border)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(bright())
                            .child(host.to_string()),
                    )
                    .child(
                        h_flex()
                            .gap_1p5()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(div().size(px(7.)).rounded_full().bg(color))
                            .child(state.status.label())
                            .children(state.is_waiting().then(|| activity(8, self.seconds()))),
                    ),
            )
            // The 3D client cannot go through another server, and so would show
            // the user's IP address.
            .when(
                self.has_3d && self.through.read(cx).value().trim().is_empty(),
                |row| {
                    row.child(
                        Button::new("visit-3d")
                            .ghost()
                            .small()
                            .label("3D")
                            .tooltip("Walk around in 3D")
                            .accessibility_label("Visit in 3D")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.visit_in_3d(window, cx);
                            })),
                    )
                },
            )
            .child(
                Button::new("disconnect")
                    .ghost()
                    .small()
                    .icon(Glyph::Leave)
                    .tooltip("Leave this server")
                    .accessibility_label("Leave this server")
                    .on_click(cx.listener(|this, _, window, cx| this.disconnect(window, cx))),
            )
    }

    fn channel_list(&self, state: &State, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let channels = self.channels.iter().enumerate().map(|(index, name)| {
            let current = *name == state.channel && !self.managing;
            let target = name.clone();
            place(("channel", index), Glyph::Hash, name, current, cx)
                .on_click(cx.listener(move |this, _, _, cx| this.join(&target, cx)))
                .test_support()
        });
        v_flex()
            .flex_1()
            .min_h_0()
            .overflow_y_scrollbar()
            .p_2()
            // Room for the scrollbar.
            .pr(px(14.))
            .gap_0p5()
            .children(channels)
            .child(
                Input::new(&self.new_channel)
                    .aria_label("Join a channel")
                    .appearance(false)
                    .prefix(Icon::new(Glyph::Plus).small().text_color(muted)),
            )
    }

    /// Leads owners to the list of members.
    fn members_link(
        &self,
        state: &State,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        if !state.can_invite || !state.is_online() {
            return None;
        }
        let row = place("members", Glyph::Users, "Members", self.managing, cx);
        let row = row.on_click(cx.listener(|this, _, _, cx| this.manage(true, cx)));
        Some(row.test_support())
    }

    fn voice_panel(&self, state: &State, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let panel = v_flex()
            .flex_none()
            .p_3()
            .gap_2p5()
            .border_t_1()
            .border_color(theme.border);
        let myself = h_flex()
            .gap_2()
            .child(avatar(&state.me(), px(30.), cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(bright())
                            .child(state.name.clone()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(state.voice_summary()),
                    ),
            )
            .children(
                state
                    .is_voice_waiting()
                    .then(|| activity(6, self.seconds())),
            );
        if !state.in_voice {
            return panel.child(myself).child(
                Button::new("voice")
                    .primary()
                    .w_full()
                    .icon(Glyph::Voice)
                    .label("Join voice")
                    .disabled(!state.is_online())
                    .tooltip("F2")
                    .on_click(cx.listener(|this, _, _, _| this.toggle_voice())),
            );
        }
        let (glyph, label) = if state.muted {
            (Glyph::MicOff, "Unmute")
        } else {
            (Glyph::Mic, "Mute")
        };
        panel.child(myself).child(
            h_flex()
                .gap_2()
                .child(
                    Button::new("mute")
                        .flex_1()
                        .icon(glyph)
                        .label(label)
                        .selected(state.muted)
                        .when(state.muted, |button| button.danger())
                        .tooltip("F3")
                        .on_click(cx.listener(|this, _, _, _| this.toggle_mute())),
                )
                .child(
                    Button::new("captions")
                        .icon(Glyph::Captions)
                        .selected(state.captioning)
                        .tooltip("Show people what you say as text (F4). Needs Hex.")
                        .on_click(cx.listener(|this, _, _, _| this.toggle_captions())),
                )
                .child(
                    Button::new("voice")
                        .flex_1()
                        .danger()
                        .icon(Glyph::HangUp)
                        .label("Leave")
                        .tooltip("F2")
                        .on_click(cx.listener(|this, _, _, _| this.toggle_voice())),
                ),
        )
    }
}

/// Somewhere to go, lit up if that is where the user is.
fn place(
    id: impl Into<ElementId>,
    glyph: Glyph,
    name: &str,
    current: bool,
    cx: &App,
) -> Stateful<Div> {
    let theme = cx.theme();
    let (hover, panel) = (theme.accent, theme.sidebar);
    let label = div().min_w_0().truncate().child(name.to_string());
    let icon = Icon::new(glyph).small();
    let row = h_flex()
        .id(id)
        .relative()
        .h(px(34.))
        .pl_3()
        .pr_2()
        .gap_1p5()
        .rounded(theme.radius);
    if current {
        // The words stay readable over the dots.
        let plated = |part: Div| part.rounded(px(5.)).bg(panel);
        row.text_color(bright())
            .font_weight(FontWeight::MEDIUM)
            .child(lit())
            .child(plated(div()).child(icon.text_color(you())))
            .child(plated(label).px_1p5())
    } else {
        row.text_color(theme.muted_foreground)
            .hover(move |row| row.bg(hover).text_color(bright()))
            .child(icon)
            .child(label.px_1p5())
    }
}
