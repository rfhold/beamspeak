//! Everyone in the channel.

use std::rc::Rc;

use beamspeak_core::{LinkPhase, Member, State};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{ActiveTheme, Icon, Sizable, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, FontWeight, Pixels, div, px, uniform_list};

use crate::app::BeamSpeak;
use crate::assets::Glyph;
use crate::theme::name_color;

const ROW: Pixels = px(40.);

pub enum Row {
    Heading(&'static str, usize),
    Person(Member),
}

impl BeamSpeak {
    pub(crate) fn list_people(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let rows = Rc::clone(&self.people);
        // Only the rows in view are drawn, so a crowd costs nothing extra.
        let list = uniform_list("people", rows.len(), move |range, _, cx| {
            rows[range].iter().map(|row| draw(row, cx)).collect()
        });
        v_flex()
            .w(px(224.))
            .flex_none()
            .h_full()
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
    let groups = state.groups().into_iter();
    groups
        .flat_map(|(name, members)| {
            let heading = Row::Heading(name, members.len());
            std::iter::once(heading).chain(members.into_iter().map(Row::Person))
        })
        .collect()
}

fn draw(row: &Row, cx: &App) -> impl IntoElement + use<> {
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
    let trouble = match member.link_phase() {
        Some(LinkPhase::Connecting) => Some((Glyph::Loader, theme.muted_foreground)),
        Some(LinkPhase::Failed) => Some((Glyph::Warning, theme.warning)),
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
        .children(trouble.map(|(glyph, color)| Icon::new(glyph).small().text_color(color)))
}

/// The start of someone's name in their color, ringed while they talk.
pub fn avatar(member: &Member, size: Pixels, cx: &App) -> impl IntoElement + use<> {
    let color = name_color(&member.name);
    let ring = if member.speaking {
        cx.theme().success
    } else {
        gpui_kit::transparent_black()
    };
    let initials: String = member.name.chars().take(2).collect();
    div()
        .flex_none()
        .p(px(2.))
        .rounded(px(9.))
        .border_2()
        .border_color(ring)
        .child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .size(size)
                .rounded(px(6.))
                .bg(color.opacity(0.2))
                .text_color(color)
                .text_size(size * 0.45)
                .font_weight(FontWeight::SEMIBOLD)
                .child(initials),
        )
}
