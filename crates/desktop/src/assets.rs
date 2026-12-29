//! Fonts and icons, built in so that the window looks the same everywhere.

use std::borrow::Cow;

use gpui_kit::component::IconNamed;
use gpui_kit::{App, AssetSource, Result, SharedString};

pub const SANS: &str = "Noto Sans";
pub const MONO: &str = "Noto Sans Mono";

pub fn load_fonts(cx: &App) {
    let fonts: [&[u8]; 5] = [
        include_bytes!("../fonts/NotoSans-Regular.ttf"),
        include_bytes!("../fonts/NotoSans-Italic.ttf"),
        include_bytes!("../fonts/NotoSans-Medium.ttf"),
        include_bytes!("../fonts/NotoSans-Bold.ttf"),
        include_bytes!("../fonts/NotoSansMono-Regular.ttf"),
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
    ArrowUp "arrow-up"
    Bell "bell"
    BellOff "bell-off"
    Captions "captions"
    Check "check"
    ChevronDown "chevron-down"
    Close "x"
    Download "download"
    Ellipsis "ellipsis"
    Field "field"
    File "file"
    Hash "hash"
    Home "house"
    ImageOff "image-off"
    Leave "log-out"
    LoaderCircle "loader-circle"
    Lock "lock"
    Mic "mic"
    MicOff "mic-off"
    HangUp "phone-off"
    Message "message-circle"
    Call "phone"
    Camera "video"
    Screen "monitor-up"
    Maximize "maximize"
    Paperclip "paperclip"
    Play "play"
    Plus "plus"
    Send "send"
    Server "server"
    User "user"
    Users "users"
    Voice "audio-lines"
    Warning "triangle-alert"
    Wordmark "wordmark"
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
