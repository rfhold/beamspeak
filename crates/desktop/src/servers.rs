//! The servers to choose from, and the page where owners choose which.

use beamspeak_core::{Member, State};
use beamspeak_tower::Site;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::Input;
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme, Icon, Sizable, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{Context, Div, FontWeight, TestSupportExt, div, px};

use crate::app::{BeamSpeak, Removal, View};
use crate::assets::Glyph;
use crate::members::{plate, row, words};
use crate::people::avatar;
use crate::theme::{bright, system, you};

const ABOUT: &str = "Everyone here sees these servers and reaches them through this one, so the \
                     others never learn anyone's IP address. Whoever runs a server decides who \
                     gets in.";

impl BeamSpeak {
    /// A server for each click, if there is a choice.
    pub(crate) fn strip(
        &self,
        state: &State,
        voice: &State,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        if self.sites.len() < 2 {
            return None;
        }
        let tiles = self.sites.iter().enumerate();
        let tiles: Vec<_> = tiles
            .map(|(index, site)| self.tile(index, site, state, voice, cx))
            .collect();
        let strip = v_flex()
            .id("strip")
            .w(px(60.))
            .h_full()
            .py(px(11.))
            .gap_2()
            .overflow_y_scroll()
            .children(tiles);
        let line = div().flex_none().h_full().border_r_1();
        Some(line.border_color(cx.theme().border).child(strip))
    }

    /// The bar marks the server in view, the pip those with something new, and
    /// the ring the one where the user is in voice.
    fn tile(
        &self,
        index: usize,
        site: &Site,
        state: &State,
        voice: &State,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let current = site.url == state.server;
        let unread = self.unread.contains(&site.url);
        let mut member = named(&site.name);
        member.speaking = voice.in_voice && voice.server == site.url;
        let quiet = !current && !unread && !member.speaking;
        let mark = match (current, unread) {
            (true, _) => Some((px(3.), px(28.), you())),
            (false, true) => Some((px(5.), px(8.), system())),
            (false, false) => None,
        };
        let mark = mark.map(|(width, height, color)| {
            let bar = div().absolute().left_0().top((px(42.) - height) / 2.);
            bar.w(width).h(height).rounded_r(width).bg(color)
        });
        let (url, name) = (site.url.clone(), site.name.clone());
        div()
            .id(("server", index))
            .relative()
            .flex_none()
            .flex()
            .justify_center()
            .w_full()
            .h(px(42.))
            .when(quiet, |tile| {
                tile.opacity(0.65).hover(|tile| tile.opacity(1.))
            })
            .children(mark)
            .child(avatar(&member, px(34.), cx))
            .tooltip(move |window, cx| Tooltip::new(name.clone()).build(window, cx))
            .on_click(cx.listener(move |this, _, _, cx| this.show(&url, cx)))
            .test_support()
    }

    pub(crate) fn servers(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let (muted, danger) = (theme.muted_foreground, theme.danger);
        let heading = h_flex()
            .h(px(60.))
            .flex_none()
            .px_5()
            .gap_2()
            .border_b_1()
            .border_color(theme.border)
            .child(Icon::new(Glyph::Server).text_color(muted))
            .child(
                div()
                    .flex_1()
                    .text_lg()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(bright())
                    .child("Servers"),
            )
            .child(
                Button::new("close-servers")
                    .label("Close")
                    .on_click(cx.listener(|this, _, _, cx| this.turn_to(View::Chat, cx))),
            );
        let form = h_flex()
            .p_3()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .child(Input::new(&self.new_name).aria_label("Name of the server")),
            )
            .child(
                div()
                    .flex_1()
                    .child(Input::new(&self.new_server).aria_label("Address of the server")),
            )
            .child(
                Button::new("add-server")
                    .primary()
                    .icon(Glyph::Plus)
                    .label("Add server")
                    .on_click(cx.listener(|this, _, window, cx| this.add_server(window, cx))),
            );
        let problem = self.servers_problem.clone();
        let mut list = plate(cx);
        for (index, site) in self.sites.iter().enumerate() {
            list = list.child(self.server_row(index, site, cx));
        }
        let content = v_flex()
            .w_full()
            .max_w(px(600.))
            .gap_3()
            .child(div().text_color(muted).child(ABOUT))
            .child(plate(cx).child(form))
            .children(problem.map(|problem| div().text_color(danger).child(problem)))
            .child(
                div()
                    .pt_4()
                    .text_sm()
                    .text_color(muted)
                    .child(format!("Servers \u{b7} {}", self.sites.len())),
            )
            .child(list);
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

    fn server_row(&self, index: usize, site: &Site, cx: &mut Context<Self>) -> Div {
        let line = row(index, cx).child(avatar(&named(&site.name), px(26.), cx));
        if self.renaming.as_ref() == Some(&site.url) {
            let name = Input::new(&self.other_name).aria_label("New name");
            return line.child(div().flex_1().child(name)).child(
                Button::new("save-name")
                    .primary()
                    .label("Save")
                    .on_click(cx.listener(|this, _, window, cx| this.rename_server(window, cx))),
            );
        }
        let is_home = index == 0;
        let note = if is_home { "This server" } else { &site.url };
        let shift = |id: &'static str, glyph, label: &str, later: bool, cx: &mut Context<Self>| {
            let url = site.url.clone();
            Button::new((id, index))
                .small()
                .icon(glyph)
                .accessibility_label(format!("{label} {}", site.name))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.change_servers(|layout, home| {
                        layout.shift(&url, home, later);
                        Ok(())
                    });
                    cx.notify();
                }))
        };
        let up = (index > 1).then(|| shift("earlier", Glyph::ArrowUp, "Move up", false, cx));
        let last = index + 1 == self.sites.len();
        let down =
            (!is_home && !last).then(|| shift("later", Glyph::ArrowDown, "Move down", true, cx));
        // The one at home may have no place in the tower.
        let rename = self.layout.urls().contains(&site.url).then(|| {
            let site = site.clone();
            Button::new(("rename", index))
                .small()
                .label("Rename")
                .accessibility_label(format!("Rename {}", site.name))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.begin_renaming(&site, window, cx);
                }))
        });
        let remove = (!is_home).then(|| {
            let removal = Removal::Server(site.url.clone());
            let sure = self.removing.as_ref() == Some(&removal);
            Button::new(("remove-server", index))
                .small()
                .danger()
                .label(if sure { "Sure?" } else { "Remove" })
                .accessibility_label(format!("Remove {}", site.name))
                .on_click(cx.listener(move |this, _, _, cx| this.remove(removal.clone(), cx)))
        });
        line.child(words(
            site.name.clone(),
            note.into(),
            cx.theme().muted_foreground,
        ))
        .children(up)
        .children(down)
        .children(rename)
        .children(remove)
    }
}

/// Something of which only the name matters.
fn named(name: &str) -> Member {
    Member {
        name: name.into(),
        ..Default::default()
    }
}
