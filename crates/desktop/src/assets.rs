//! Fonts and icons, built in so that the window looks the same everywhere.

use std::borrow::Cow;

use gpui_kit::component::IconNamed;
use gpui_kit::{App, AssetSource, Result, SharedString};

pub const SANS: &str = "IBM Plex Sans";
pub const MONO: &str = "IBM Plex Mono";

pub fn load_fonts(cx: &App) {
    let fonts: [&[u8]; 5] = [
        include_bytes!("../fonts/IBMPlexSans-Regular.ttf"),
        include_bytes!("../fonts/IBMPlexSans-Italic.ttf"),
        include_bytes!("../fonts/IBMPlexSans-SemiBold.ttf"),
        include_bytes!("../fonts/IBMPlexSans-Bold.ttf"),
        include_bytes!("../fonts/IBMPlexMono-Regular.ttf"),
    ];
    cx.text_system()
        .add_fonts(fonts.map(Cow::Borrowed).into())
        .expect("built-in fonts are valid");
}

macro_rules! icons {
    ($($name:ident $file:literal)*) => {
        #[derive(Clone, Copy)]
        #[allow(dead_code, reason = "some are only named by gpui-kit's components")]
        pub enum Glyph { $($name),* }

        impl IconNamed for Glyph {
            fn path(self) -> SharedString {
                match self { $(Self::$name => concat!("icons/", $file, ".svg").into()),* }
            }
        }

        fn icon(path: &str) -> Option<&'static [u8]> {
            match path {
                $(concat!("icons/", $file, ".svg") =>
                    Some(include_bytes!(concat!("../icons/", $file, ".svg"))),)*
                _ => None,
            }
        }
    };
}

icons! {
    ArrowDown "arrow-down"
    Captions "captions"
    Hash "hash"
    ImageOff "image-off"
    Leave "log-out"
    Loader "loader"
    LoaderCircle "loader-circle"
    Mic "mic"
    MicOff "mic-off"
    HangUp "phone-off"
    Plus "plus"
    Send "send"
    Voice "audio-lines"
    Warning "triangle-alert"
}

/// Serves the icons to GPUI. Pass to `with_assets`.
pub struct Icons;

impl AssetSource for Icons {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(icon(path).map(Cow::Borrowed))
    }

    fn list(&self, _: &str) -> Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}
