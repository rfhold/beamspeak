//! Where you are, where you can go, and your own voice.

use beamspeak_core::{State, Status};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::Input;
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{ActiveTheme, Disableable, Icon, Selectable, Sizable, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{ClipboardItem, Context, FontWeight, div, px};

use crate::app::BeamSpeak;
use crate::assets::Glyph;
use crate::people::avatar;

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
            .children(self.invite_panel(state, cx))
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
            Status::Connecting | Status::Offline(_) | Status::SignIn(_) => theme.warning,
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
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(host.to_string()),
                    )
                    .child(
                        h_flex()
                            .gap_1p5()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(div().size(px(7.)).rounded_full().bg(color))
                            .child(state.status.label()),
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
        let (muted, hover) = (theme.muted_foreground, theme.accent);
        let channels = self.channels.iter().enumerate().map(|(index, name)| {
            let current = *name == state.channel;
            let target = name.clone();
            h_flex()
                .id(("channel", index))
                .h(px(34.))
                .px_2()
                .gap_2()
                .rounded(theme.radius)
                .when(current, |row| {
                    row.bg(hover).font_weight(FontWeight::SEMIBOLD)
                })
                .when(!current, |row| row.text_color(muted))
                .hover(move |row| row.bg(hover))
                .child(Icon::new(Glyph::Hash).small().text_color(muted))
                .child(div().min_w_0().truncate().child(name.clone()))
                .on_click(cx.listener(move |this, _, _, _| this.join(&target)))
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

    /// For owners: a link to send to someone.
    fn invite_panel(
        &self,
        state: &State,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        if !state.can_invite || !state.is_online() {
            return None;
        }
        let theme = cx.theme();
        let panel = v_flex()
            .flex_none()
            .p_3()
            .gap_2()
            .border_t_1()
            .border_color(theme.border);
        let Some(link) = state.invite.clone() else {
            return Some(
                panel.child(
                    Button::new("invite")
                        .w_full()
                        .icon(Glyph::Plus)
                        .label("Invite someone")
                        .on_click(cx.listener(|this, _, _, _| this.invite())),
                ),
            );
        };
        let shown = link.clone();
        Some(
            panel
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("Lets one person in, within 7 days:"),
                )
                .child(div().text_xs().truncate().child(shown))
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("copy-invite")
                                .primary()
                                .flex_1()
                                .label("Copy link")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(link.clone()));
                                    this.dismiss_invite();
                                })),
                        )
                        .child(
                            Button::new("dismiss-invite")
                                .label("Close")
                                .on_click(cx.listener(|this, _, _, _| this.dismiss_invite())),
                        ),
                ),
        )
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
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(state.name.clone()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(state.voice_summary()),
                    ),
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
