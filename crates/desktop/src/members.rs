//! Who may use the server, for its owners.

use std::time::{SystemTime, UNIX_EPOCH};

use beamspeak_core::{Member, OpenInvite, Person, State};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::NumberInput;
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{ActiveTheme, Disableable, Icon, Sizable, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{App, ClipboardItem, Context, Div, FontWeight, Hsla, TestSupportExt, div, px};

use crate::app::{BeamSpeak, Removal, View};
use crate::assets::Glyph;
use crate::dots::activity;
use crate::people::avatar;
use crate::theme::{bright, line, system};

impl BeamSpeak {
    pub(crate) fn members(
        &self,
        state: &State,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let heading = h_flex()
            .h(px(60.))
            .flex_none()
            .px_5()
            .gap_2()
            .border_b_1()
            .border_color(theme.border)
            .child(Icon::new(Glyph::Users).text_color(muted))
            .child(
                div()
                    .flex_1()
                    .text_lg()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(bright())
                    .child("Members"),
            )
            .child(
                Button::new("close-members")
                    .label("Close")
                    .on_click(cx.listener(|this, _, _, cx| this.turn_to(View::Chat, cx))),
            );
        let status = match &state.roster {
            _ if !state.is_online() => Some(div().child("Not connected")),
            None => Some(div().child(activity(12, self.seconds()))),
            Some(_) => None,
        };
        let content = v_flex()
            .w_full()
            .max_w(px(600.))
            .gap_3()
            .child(
                div()
                    .text_color(muted)
                    .child("Only the people listed here can enter this server."),
            )
            .child(self.invitation(state, cx))
            .children(status.map(|status| status.pt_3().text_color(muted)))
            .children(self.roster(state, cx));
        v_flex().flex_1().min_w_0().h_full().child(heading).child(
            div().flex_1().min_h_0().child(
                v_flex()
                    .size_full()
                    .overflow_y_scrollbar()
                    .p_5()
                    .items_center()
                    .child(content),
            ),
        )
    }

    /// Makes a link to send to others.
    fn invitation(&self, state: &State, cx: &mut Context<Self>) -> Div {
        let Some(invite) = &state.invite else {
            let people = NumberInput::new(&self.invited).accessibility_label("People");
            let label = div().text_color(cx.theme().muted_foreground);
            return h_flex()
                .gap_2()
                .child(label.child("People"))
                .child(div().id("invited").w(px(110.)).child(people).test_support())
                .child(
                    Button::new("invite")
                        .primary()
                        .icon(Glyph::Plus)
                        .label("Create invite link")
                        .disabled(!state.is_online())
                        .on_click(cx.listener(|this, _, window, cx| this.invite(window, cx))),
                );
        };
        let buttons = h_flex()
            .gap_2()
            .child(copy("copy-invite", &invite.link).primary())
            .child(
                Button::new("dismiss-invite")
                    .label("Done")
                    .on_click(cx.listener(|this, _, _, _| this.dismiss_invite())),
            );
        plate(cx)
            .p_4()
            .gap_3()
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(invite.instructions()),
            )
            .child(
                div()
                    .truncate()
                    .text_color(bright())
                    .child(invite.link.clone()),
            )
            .child(buttons)
    }

    fn roster(&self, state: &State, cx: &mut Context<Self>) -> Vec<Div> {
        let Some(roster) = state.roster.as_ref().filter(|_| state.is_online()) else {
            return Vec::new();
        };
        let muted = cx.theme().muted_foreground;
        let heading = |name: &str, count| {
            div()
                .pt_4()
                .text_sm()
                .text_color(muted)
                .child(format!("{name} \u{b7} {count}"))
        };
        let mut people = plate(cx);
        for (index, person) in roster.people.iter().enumerate() {
            people = people.child(self.person(index, person, cx));
        }
        let mut parts = vec![heading("People with access", roster.people.len()), people];
        if !roster.invites.is_empty() {
            let mut invites = plate(cx);
            for (index, invite) in roster.invites.iter().enumerate() {
                invites = invites.child(open_invite(index, invite, cx));
            }
            parts.push(heading("Open invites", roster.invites.len()));
            parts.push(invites);
        }
        parts
    }

    fn person(&self, index: usize, person: &Person, cx: &mut Context<Self>) -> Div {
        let member = Member {
            name: person.name.clone(),
            ..Default::default()
        };
        let you = if person.is_me { " (you)" } else { "" };
        let user = person.user;
        let sure = self.removing == Some(Removal::Member(user));
        let button = (!person.is_owner).then(|| {
            Button::new(("remove", index))
                .small()
                .danger()
                .label(if sure { "Sure?" } else { "Remove" })
                .accessibility_label(format!("Remove {}", person.name))
                .on_click(cx.listener(move |this, _, _, cx| this.remove(Removal::Member(user), cx)))
        });
        row(index, cx)
            .child(avatar(&member, px(26.), cx))
            .child(words(
                format!("{}{you}", person.name),
                person.note().into(),
                if person.present {
                    system()
                } else {
                    cx.theme().muted_foreground
                },
            ))
            .children(button)
    }
}

fn open_invite(index: usize, invite: &OpenInvite, cx: &mut Context<BeamSpeak>) -> Div {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let now = now.unwrap_or_default().as_millis() as u64;
    let color = if invite.ends_soon(now) {
        cx.theme().danger
    } else {
        cx.theme().muted_foreground
    };
    // Enough to find it again in a message.
    let name = invite.code.get(..8).unwrap_or(&invite.code);
    let code = invite.code.clone();
    row(index, cx)
        .child(words(format!("Invite {name}"), invite.note(now), color))
        .child(copy(("copy", index), &invite.link).small())
        .child(
            Button::new(("cancel", index))
                .small()
                .danger()
                .label("Cancel")
                .accessibility_label(format!("Cancel invite {name}"))
                .on_click(cx.listener(move |this, _, _, _| this.cancel_invite(&code))),
        )
}

fn copy(id: impl Into<gpui_kit::ElementId>, link: &str) -> Button {
    let link = link.to_string();
    Button::new(id)
        .label("Copy link")
        .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(link.clone())))
}

pub fn plate(cx: &App) -> Div {
    v_flex()
        .w_full()
        .rounded(px(16.))
        .border_1()
        .border_color(line())
        .bg(cx.theme().sidebar)
}

pub fn row(index: usize, cx: &App) -> Div {
    h_flex()
        .pl_4()
        .pr_3()
        .py_2()
        .gap_3()
        .when(index > 0, |row| {
            row.border_t_1().border_color(cx.theme().border)
        })
}

/// A name and what there is to say about it.
pub fn words(name: String, note: String, color: Hsla) -> Div {
    v_flex()
        .flex_1()
        .min_w_0()
        .child(
            div()
                .truncate()
                .font_weight(FontWeight::MEDIUM)
                .text_color(bright())
                .child(name),
        )
        .child(div().text_xs().text_color(color).child(note))
}
