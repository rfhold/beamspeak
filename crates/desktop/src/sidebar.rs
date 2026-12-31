//! Where you are, where you can go, and your own voice.

use beamspeak_core::{Member, State, Status, is_direct};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::Input;
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{ActiveTheme, Disableable, Icon, Selectable, Sizable, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Div, ElementId, FontWeight, Stateful, TestSupportExt, div, px,
};

use crate::app::{BeamSpeak, View};
use crate::assets::Glyph;
use crate::contacts::home;
use crate::dots::{activity, levels};
use crate::mention::mark;
use crate::people::avatar;
use crate::theme::{bright, lit, system, you};

impl BeamSpeak {
    pub(crate) fn sidebar(
        &self,
        state: &State,
        voice: &State,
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
            .children(self.managing(state, cx))
            .children(self.moving_home(state, cx))
            .child(self.voice_panel(state, voice, cx))
    }

    fn server_heading(&self, state: &State, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let name = self.site(&state.server).map(|site| site.name.clone());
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
                            .children(name),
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
            .when(self.has_3d && !state.is_guest, |row| {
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
            })
            .child(
                Button::new("disconnect")
                    .ghost()
                    .small()
                    .icon(Glyph::Leave)
                    .tooltip("Leave this server")
                    .accessibility_label("Leave this server")
                    .on_click(cx.listener(|this, _, window, cx| this.disconnect(Some(window), cx))),
            )
    }

    fn channel_list(&self, state: &State, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let channels = self.channels_of(state);
        let shows_channel = self.page() == View::Chat && self.phone.is_none();
        let is_private = |name: &str| {
            let mut listed = state.channels.iter();
            listed.any(|it| it.private && it.name == name)
        };
        let channels = channels.iter().enumerate().map(|(index, name)| {
            let remembered = state
                .channels
                .iter()
                .any(|it| it.name == *name && it.remembered);
            let current = *name == state.channel && shows_channel;
            let glyph = match is_private(name) {
                true => Glyph::Lock,
                false => Glyph::Hash,
            };
            let target = name.clone();
            let called = state.mentioned.contains(name);
            place(("channel", index), glyph, name, current, cx)
                .when(remembered, |row| {
                    row.child(div().text_xs().text_color(muted).child("Remembered"))
                })
                .when(called, |row| row.child(div().flex_1()).child(mark()))
                .on_click(cx.listener(move |this, _, _, cx| this.join(&target, cx)))
                .test_support()
        });
        let is_home = self.page() == View::Contacts;
        let contacts = place("contacts", Glyph::User, home(state), is_home, cx)
            .when(!state.contacts.asking.is_empty(), |row| {
                let pip = div().flex_none().size(px(8.)).rounded_full().bg(system());
                row.text_color(bright()).child(div().flex_1()).child(pip)
            })
            .on_click(cx.listener(|this, _, _, cx| this.turn_to(View::Contacts, cx)))
            .test_support();
        let may_enter = state.is_admitted() && !state.is_guest;
        v_flex()
            .flex_1()
            .min_h_0()
            .overflow_y_scrollbar()
            .p_2()
            // Room for the scrollbar.
            .pr(px(14.))
            .gap_0p5()
            .child(contacts)
            .children(channels)
            .children(may_enter.then(|| {
                div().id("new-channel").child(Input::new(&self.inputs.new_channel)
                    .aria_label("Join a channel")
                    .appearance(false)
                    .prefix(Icon::new(Glyph::Hash).small().text_color(muted))).test_support()
            }))
            .children((may_enter && state.is_online() && state.is_owner && state.can_create_channel).then(|| {
                let name = self.typed_channel(cx);
                let section = v_flex().px_2().gap_1().text_xs().text_color(muted);
                if name.is_empty() {
                    return section.child("Enter a name to open or create a channel.");
                }
                if state.channels.iter().any(|it| it.name == name && !it.remembered) {
                    return section.child("Already listed. Press Enter to open.");
                }
                let create = |private| {
                    let name = name.clone();
                    let server = state.server.clone();
                    cx.listener(move |this, _, window, cx| {
                        this.create_channel(&server, &name, private, window, cx);
                    })
                };
                section.child("Enter opens quietly. Creating lists existing history for everyone allowed in.")
                    .child(Button::new("create-channel").small().label("Create for members").on_click(create(false)))
                    .child(Button::new("create-private-channel").small().icon(Glyph::Lock).label("Create private channel").on_click(create(true)))
            }))
            .children(self.direct_list(state, cx))
    }

    /// The user's private conversations, and a way to begin one.
    fn direct_list(&self, state: &State, cx: &mut Context<Self>) -> Option<Div> {
        if !state.has_directs {
            return None;
        }
        let muted = cx.theme().muted_foreground;
        let shown = self.phone.as_ref().filter(|_| self.page() == View::Chat);
        let directs = state.listed_directs().into_iter().enumerate();
        let directs = directs.map(|(index, (scope, direct))| {
            let name = direct.name();
            let person = Member {
                name: name.clone(),
                ..Default::default()
            };
            let current = shown.is_some_and(|phone| phone.channel == *scope);
            let face = avatar(&person, px(18.), cx).into_any_element();
            let sign = if !direct.talking.is_empty() {
                Some(levels(self.seconds()).into_any_element())
            } else {
                let pip = div().flex_none().size(px(8.)).rounded_full().bg(system());
                direct.is_unread().then(|| pip.into_any_element())
            };
            let target = scope.clone();
            row(("direct", index), face, &name, current, cx)
                .when(sign.is_some(), |row| {
                    row.text_color(bright()).child(div().flex_1())
                })
                .children(sign)
                .on_click(cx.listener(move |this, _, _, cx| this.show_direct(&target, cx)))
                .test_support()
        });
        let directs: Vec<_> = directs.collect();
        let heading = div().pt_3().px_2().pb_1().text_sm().text_color(muted);
        let section = v_flex().gap_0p5().child(heading.child("Private"));
        Some(
            section.children(directs).child(
                Input::new(&self.inputs.new_person)
                    .aria_label("Write to someone in private, by name")
                    .appearance(false)
                    .prefix(Icon::new(Glyph::Plus).small().text_color(muted)),
            ),
        )
    }

    /// Leads owners to what they manage.
    fn managing(&self, state: &State, cx: &mut Context<Self>) -> Option<Div> {
        let at_home = state.server == self.home;
        let members = match state.can_manage {
            true => "Members",
            false => "Invite people",
        };
        let links = [
            (
                state.can_invite || state.can_manage,
                "members",
                Glyph::Users,
                members,
                View::Members,
            ),
            (
                self.writable && at_home,
                "servers",
                Glyph::Server,
                "Servers",
                View::Servers,
            ),
        ];
        let links = links
            .into_iter()
            .filter(|(allowed, ..)| *allowed && state.is_admitted());
        let links = links.map(|(_, id, glyph, name, view)| {
            place(id, glyph, name, self.view == view, cx)
                .on_click(cx.listener(move |this, _, _, cx| this.turn_to(view, cx)))
                .test_support()
        });
        let mut links: Vec<_> = links.collect();
        if !state.accounts.is_empty() && !state.handle.is_empty() {
            let page = format!("{}/", state.accounts);
            // Devices, passkeys, agents, and deleting it.
            let account = place("account", Glyph::User, "Your account", false, cx);
            let account = account.on_click(move |_, _, cx| cx.open_url(&page));
            links.push(account.test_support());
        }
        let line = v_flex().flex_none().p_2().gap_0p5().border_t_1();
        let line = line.border_color(cx.theme().border);
        (!links.is_empty()).then(|| line.children(links))
    }

    /// Lets the user connect directly to a server that they reach through
    /// another one.
    fn moving_home(&self, state: &State, cx: &mut Context<Self>) -> Option<Div> {
        let server = state.server.clone();
        if server == self.home || !state.is_admitted() {
            return None;
        }
        let theme = cx.theme();
        let panel = v_flex().flex_none().p_2().border_t_1();
        let panel = panel.border_color(theme.border);
        if self.moving.as_ref() != Some(&server) {
            let offer = place("move-home", Glyph::Home, "Make this my home", false, cx);
            return Some(
                panel.child(
                    offer
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.moving = Some(server.clone());
                            cx.notify();
                        }))
                        .test_support(),
                ),
            );
        }
        let host = |url: &str| url.split("://").last().unwrap_or_default().to_string();
        let name = |url: &str| {
            self.site(url)
                .map_or_else(|| host(url), |it| it.name.clone())
        };
        let effect = format!(
            "You will connect to {} directly. It will see your IP address, and {} no longer \
             passes your traffic on. Voice stops.",
            name(&server),
            name(&self.home),
        );
        let effect = div()
            .text_sm()
            .text_color(theme.muted_foreground)
            .child(effect);
        let stay = Button::new("stay").label("Cancel");
        let stay = stay.on_click(cx.listener(|this, _, _, cx| {
            this.moving = None;
            cx.notify();
        }));
        let go = Button::new("make-home").primary().label("Make home");
        let go = go.on_click(cx.listener(move |this, _, window, cx| {
            this.connect_to(&server, window, cx);
        }));
        let buttons = h_flex().gap_2().child(go).child(stay);
        Some(panel.p_3().gap_2p5().child(effect).child(buttons))
    }

    /// The user's voice, wherever that is.
    fn voice_panel(
        &self,
        state: &State,
        voice: &State,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let panel = v_flex()
            .flex_none()
            .p_3()
            .gap_2p5()
            .border_t_1()
            .border_color(theme.border);
        let myself = h_flex()
            .gap_2()
            .child(avatar(&voice.me(), px(30.), cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(bright())
                            .child(voice.name.clone()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(voice.voice_summary()),
                    ),
            )
            .children(
                voice
                    .is_voice_waiting()
                    .then(|| activity(6, self.seconds())),
            );
        if !voice.in_voice {
            // A conversation has its own button.
            if self.phone.is_some() || state.channel.is_empty() {
                return panel.child(myself);
            }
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
        let (glyph, label) = if voice.muted {
            (Glyph::MicOff, "Unmute")
        } else {
            (Glyph::Mic, "Mute")
        };
        let in_call = is_direct(&voice.channel);
        let in_view = match &self.phone {
            Some(phone) if in_call => phone.channel == voice.channel,
            _ => !in_call,
        };
        let elsewhere = (voice.server != state.server || !in_view).then(|| {
            let name = self.site(&voice.server).map_or("", |site| &site.name);
            let (glyph, place) = match in_call {
                true => (Glyph::Call, voice.title()),
                false => (Glyph::Voice, format!("{name} #{}", voice.channel)),
            };
            v_flex()
                .gap_2()
                .child(
                    Button::new("return")
                        .icon(glyph)
                        .label(place)
                        .tooltip("Go there")
                        .on_click(cx.listener(|this, _, _, cx| this.go_to_voice(cx))),
                )
                .children(
                    (self.phone.is_none() && !state.channel.is_empty()).then(|| {
                        Button::new("talk-here")
                            .label("Talk here")
                            .tooltip("Moves your voice to this server")
                            .disabled(!state.is_online())
                            .on_click(cx.listener(|this, _, _, _| this.talk_here()))
                    }),
                )
        });
        let shares = self.share_buttons(voice, cx);
        panel
            .child(myself)
            .children(elsewhere)
            .children(shares)
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("mute")
                            .flex_1()
                            .icon(glyph)
                            .label(label)
                            .selected(voice.muted)
                            .when(voice.muted, |button| button.danger())
                            .tooltip("F3")
                            .on_click(cx.listener(|this, _, _, _| this.toggle_mute())),
                    )
                    .child(
                        Button::new("captions")
                            .icon(Glyph::Captions)
                            .selected(voice.captioning)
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
pub(crate) fn place(
    id: impl Into<ElementId>,
    glyph: Glyph,
    name: &str,
    current: bool,
    cx: &App,
) -> Stateful<Div> {
    let icon = Icon::new(glyph).small();
    let icon = icon.when(current, |icon| icon.text_color(you()));
    row(id, icon.into_any_element(), name, current, cx)
}

/// The same with any picture in front.
fn row(
    id: impl Into<ElementId>,
    icon: AnyElement,
    name: &str,
    current: bool,
    cx: &App,
) -> Stateful<Div> {
    let theme = cx.theme();
    let (hover, panel) = (theme.accent, theme.sidebar);
    let label = div().min_w_0().truncate().child(name.to_string());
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
            .child(plated(div()).child(icon))
            .child(plated(label).px_1p5())
    } else {
        row.text_color(theme.muted_foreground)
            .hover(move |row| row.bg(hover).text_color(bright()))
            .child(icon)
            .child(label.px_1p5())
    }
}
