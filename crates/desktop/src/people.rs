//! Everyone in the channel.

use std::rc::Rc;

use beamspeak_core::{LinkPhase, Member, State, hex};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{ActiveTheme, Icon, Sizable, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Div, Pixels, SharedString, div, px, uniform_list};

use crate::app::BeamSpeak;
use crate::assets::Glyph;
use crate::dots::{activity, face, levels};
use crate::matter::{Matter, about, dots, options};
use crate::theme::name_color;

const ROW: Pixels = px(40.);

pub enum Row {
    Heading(&'static str, usize),
    Person(Box<Member>),
}

impl BeamSpeak {
    pub(crate) fn list_people(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (rows, seconds) = (Rc::clone(&self.people), self.seconds());
        // Whom the user can write to: not themselves, nor whom they write to now.
        let open = self.state.as_ref().filter(|it| it.has_directs);
        let own = open.filter(|_| self.phone.is_none());
        let own = own.map(|it| it.handle.clone());
        let this = cx.entity();
        // Only the rows in view are drawn, so a crowd costs nothing extra.
        let list = uniform_list("people", rows.len(), move |range, _, cx| {
            range
                .map(|index| {
                    let line = draw(&rows[index], seconds, cx);
                    let Row::Person(member) = &rows[index] else {
                        return line;
                    };
                    let handle = member.handle.clone();
                    let reachable = !handle.is_empty() && !member.blocked;
                    let write = own.as_ref().filter(|own| reachable && **own != handle);
                    let write = write.map(|_| {
                        let this = this.clone();
                        Button::new(SharedString::from(format!("write-{handle}")))
                            .ghost()
                            .xsmall()
                            .icon(Glyph::Message)
                            .tooltip("Write in private")
                            .accessibility_label(format!("Write to {} in private", member.name))
                            .on_click(move |_, window, cx| {
                                let people = vec![handle.clone()];
                                this.update(cx, |this, cx| this.write_to(people, window, cx));
                            })
                    });
                    let options = this.read(cx).in_view().and_then(|state| {
                        let acts = about(state, &member.user);
                        let matter = Matter::person(state, &member.name, member.user);
                        let id = format!("person-{index}").into();
                        let label = format!("Options for {}", member.name);
                        (!acts.is_empty())
                            .then(|| options(id, label, dots(), (matter, acts), this.clone()))
                    });
                    line.children(write).children(options)
                })
                .collect()
        });
        v_flex()
            .w(px(224.))
            .flex_none()
            .h_full()
            .bg(cx.theme().sidebar)
            .border_l_1()
            .border_color(cx.theme().border)
            .relative()
            .child(
                list.track_scroll(&self.people_scroll)
                    .size_full()
                    .px_2()
                    .py_1(),
            )
            .vertical_scrollbar(&self.people_scroll)
    }
}

pub fn rows(state: &State) -> Vec<Row> {
    let mut groups = state.groups();
    // Those who are here have their place already.
    let here = |user: &[u8; 32]| {
        let mut members = groups.iter().flat_map(|(_, members)| members);
        members.any(|it| it.user == *user)
    };
    let away = state.blocked.iter().filter(|(user, _)| !here(user));
    let away = away.map(|(user, handle)| Member {
        name: match handle.is_empty() {
            true => hex(&user[..4]),
            false => handle.clone(),
        },
        user: *user,
        blocked: true,
        ..Default::default()
    });
    let away: Vec<_> = away.collect();
    if !away.is_empty() {
        groups.push(("Blocked", away));
    }
    groups
        .into_iter()
        .flat_map(|(name, members)| {
            let heading = Row::Heading(name, members.len());
            std::iter::once(heading).chain(members.into_iter().map(Box::new).map(Row::Person))
        })
        .collect()
}

fn draw(row: &Row, seconds: f32, cx: &App) -> Div {
    let theme = cx.theme();
    let line = h_flex().w_full().h(ROW).px_2().gap_2p5();
    let member = match row {
        Row::Heading(name, count) => {
            return line
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(format!("{name} \u{b7} {count}"));
        }
        Row::Person(member) => member,
    };
    let sign = match member.link_phase() {
        _ if member.speaking => Some(levels(seconds).into_any_element()),
        Some(LinkPhase::Connecting) => Some(activity(4, seconds).into_any_element()),
        Some(LinkPhase::Failed) => {
            let icon = Icon::new(Glyph::Warning).small();
            Some(icon.text_color(theme.warning).into_any_element())
        }
        Some(LinkPhase::Connected) | None => None,
    };
    line.child(avatar(member, px(26.), cx))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .when(member.speaking, |name| name.text_color(theme.success))
                .child(member.name.clone()),
        )
        .children(sign)
        .when(member.blocked, |line| {
            let note = div().flex_none().text_xs().text_color(theme.danger);
            line.child(note.child("Blocked"))
        })
}

/// The dots that go with someone's name, ringed while they talk.
pub fn avatar(member: &Member, size: Pixels, cx: &App) -> impl IntoElement + use<> {
    let ring = if member.speaking {
        cx.theme().success
    } else {
        gpui_kit::transparent_black()
    };
    div()
        .flex_none()
        .p(px(3.))
        .rounded(px(11.))
        .border_2()
        .border_color(ring)
        .bg(name_color(&member.name).opacity(0.1))
        .child(face(&member.name, size - px(2.)))
}
