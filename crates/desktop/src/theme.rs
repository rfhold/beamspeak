//! Tivi's "Scope" look: black, with warm white for where the user is and what
//! they can do, cool blue for what the app reports, and coral for problems. The
//! browser client has the same colors in `crates/web/static/style.css`.

use beamspeak_core::name_hue;
use gpui_kit::component::IconNamed;
use gpui_kit::component::scroll::ScrollbarMode;
use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::prelude::*;
use gpui_kit::{App, Div, Hsla, div, hsla, px, rgb, svg};

use crate::assets::{Glyph, MONO, SANS};

pub fn apply(cx: &mut App) {
    Theme::change(ThemeMode::Dark, None, cx);
    Theme::update(cx, |theme| {
        let color = |hex: u32| Hsla::from(rgb(hex));
        theme.font_family = SANS.into();
        theme.mono_font_family = MONO.into();
        theme.font_size = px(15.);
        theme.radius = px(10.);

        theme.background = color(0x000000);
        theme.foreground = color(0xc4c7cd);
        theme.muted = color(0x111114);
        theme.muted_foreground = color(0x9599a2);
        theme.border = color(0x1c1d20);
        theme.input = line();
        theme.popover = color(0x111114);
        theme.popover_foreground = bright();
        theme.sidebar = color(0x09090b);
        theme.sidebar_foreground = theme.foreground;
        theme.sidebar_border = theme.border;
        theme.accent = color(0x17181b);
        theme.accent_foreground = bright();
        theme.table_head_foreground = theme.muted_foreground;
        theme.link = system();
        theme.link_hover = bright();

        theme.primary = you();
        theme.primary_hover = color(0xffffff);
        theme.primary_active = color(0xd9d5cc);
        theme.primary_foreground = color(0x000000);
        theme.button_primary = theme.primary;
        theme.button_primary_hover = theme.primary_hover;
        theme.button_primary_active = theme.primary_active;
        theme.button_primary_foreground = theme.primary_foreground;
        theme.ring = you();
        theme.caret = you();
        theme.selection = system().opacity(0.3);

        theme.button = color(0x111114);
        theme.button_hover = color(0x17181b);
        theme.button_active = theme.border;
        theme.button_foreground = theme.foreground;
        theme.button_danger = theme.button;
        theme.button_danger_hover = theme.button_hover;
        theme.button_danger_active = theme.button_active;
        theme.button_danger_foreground = failed();
        theme.secondary = theme.accent;
        theme.secondary_hover = theme.accent;
        theme.secondary_active = theme.border;
        theme.secondary_foreground = theme.foreground;

        // Always there when there is more to see, as in browsers.
        theme.scrollbar_mode = ScrollbarMode::Always;
        theme.scrollbar = gpui_kit::transparent_black();
        theme.scrollbar_thumb = color(0x2c2e33);
        theme.scrollbar_thumb_hover = color(0x797d85);

        theme.success = system();
        theme.warning = failed();
        theme.danger = failed();
    });
}

/// A color that goes with a name.
pub fn name_color(name: &str) -> Hsla {
    hsla(name_hue(name), 0.5, 0.75, 1.)
}

/// Text that matters.
pub fn bright() -> Hsla {
    rgb(0xf1f3f7).into()
}

/// Where the user is, and what they can do.
pub fn you() -> Hsla {
    rgb(0xfaf5eb).into()
}

/// What the app reports.
pub fn system() -> Hsla {
    rgb(0xb3c7e6).into()
}

fn failed() -> Hsla {
    rgb(0xff7a69).into()
}

/// Around plates and fields.
pub fn line() -> Hsla {
    hsla(0., 0., 1., 0.13)
}

/// Dots that light up behind where the user is, with a bar at their start.
pub fn lit() -> Div {
    let dots = svg().path(Glyph::Field.path()).text_color(you());
    div()
        .absolute()
        .inset_0()
        .overflow_hidden()
        .child(dots.absolute().left(px(3.)).top_0().w(px(240.)).h(px(36.)))
        .child(div().h_full().w(px(3.)).rounded(px(2.)).bg(you()))
}
