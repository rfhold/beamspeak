//! Colors with a job: amber marks the one main thing to do, green whoever is
//! talking, and everything else stays quiet. The browser client has the same
//! ones in `crates/web/static/style.css`.

use beamspeak_core::name_hue;
use gpui_kit::component::scroll::ScrollbarMode;
use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::{App, Hsla, hsla, px, rgb};

use crate::assets::{MONO, SANS};

pub fn apply(cx: &mut App) {
    Theme::change(ThemeMode::Dark, None, cx);
    Theme::update(cx, |theme| {
        let color = |hex: u32| Hsla::from(rgb(hex));
        theme.font_family = SANS.into();
        theme.mono_font_family = MONO.into();
        theme.font_size = px(15.);
        theme.radius = px(6.);

        theme.background = color(0x14161b);
        theme.foreground = color(0xe4e6eb);
        theme.muted = color(0x22262e);
        theme.muted_foreground = color(0x9097a5);
        theme.border = color(0x292e38);
        theme.input = color(0x363c49);
        theme.popover = color(0x1e2229);
        theme.popover_foreground = theme.foreground;
        theme.sidebar = color(0x0f1115);
        theme.sidebar_foreground = theme.foreground;
        theme.sidebar_border = theme.border;
        theme.accent = color(0x262b35);
        theme.accent_foreground = theme.foreground;
        theme.table_head_foreground = theme.muted_foreground;
        theme.link = color(0x82b4f5);
        theme.link_hover = color(0xa9cbf8);

        let amber = color(0xf0b44c);
        theme.primary = amber;
        theme.primary_hover = color(0xf6c468);
        theme.primary_active = color(0xd99e38);
        theme.primary_foreground = color(0x1c1508);
        theme.button_primary = theme.primary;
        theme.button_primary_hover = theme.primary_hover;
        theme.button_primary_active = theme.primary_active;
        theme.button_primary_foreground = theme.primary_foreground;
        theme.ring = color(0x64718a);
        theme.caret = amber;
        theme.selection = theme.link.opacity(0.3);

        theme.button = theme.input.opacity(0.3);
        theme.button_hover = theme.input.opacity(0.5);
        theme.button_active = theme.input.opacity(0.7);
        theme.button_foreground = theme.foreground;
        theme.button_danger = color(0x3d2125);
        theme.button_danger_hover = color(0x4b272c);
        theme.button_danger_active = color(0x592d33);
        theme.button_danger_foreground = color(0xef7272);
        theme.secondary = theme.accent;
        theme.secondary_hover = theme.accent;
        theme.secondary_active = theme.input;
        theme.secondary_foreground = theme.foreground;

        // Always there when there is more to see, as in browsers.
        theme.scrollbar_mode = ScrollbarMode::Always;
        theme.scrollbar = gpui_kit::transparent_black();
        theme.scrollbar_thumb = theme.input;
        theme.scrollbar_thumb_hover = theme.ring;

        theme.success = color(0x4fd08a);
        theme.warning = color(0xe8c35a);
        theme.danger = color(0xef7272);
    });
}

/// A color that goes with a name.
pub fn name_color(name: &str) -> Hsla {
    hsla(name_hue(name), 0.55, 0.72, 1.)
}
