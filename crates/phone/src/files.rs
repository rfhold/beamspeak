//! Files in messages, as the apps see them. They make previews and show files
//! with what the system has for that.

use beamspeak_core::hex;

/// How to show a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FileKind {
    Image,
    Video,
    Sound,
    /// Only to be saved.
    Other,
}

/// A file of a message.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Attachment {
    /// For [`crate::Phone::load_file`].
    pub id: String,
    /// What to load to show it inline. That may be the file itself.
    pub glimpse: Option<String>,
    pub kind: FileKind,
    pub name: String,
    pub media_type: String,
    /// Its size and length, in words.
    pub about: String,
    /// In pixels. Zero if that is not known.
    pub width: u32,
    pub height: u32,
}

impl From<&beamspeak_core::Attachment> for Attachment {
    fn from(file: &beamspeak_core::Attachment) -> Self {
        Self {
            id: hex(&file.content.id),
            glimpse: file.glimpse().map(|it| hex(&it.id)),
            kind: match file.kind() {
                beamspeak_core::FileKind::Image => FileKind::Image,
                beamspeak_core::FileKind::Video => FileKind::Video,
                beamspeak_core::FileKind::Sound => FileKind::Sound,
                beamspeak_core::FileKind::Other => FileKind::Other,
            },
            name: file.name.clone(),
            media_type: file.media_type.clone(),
            about: file.describe(),
            width: file.width,
            height: file.height,
        }
    }
}

/// A file to send. The core removes from it where a photo was taken.
#[derive(Clone, uniffi::Record)]
pub struct NewFile {
    pub name: String,
    pub media_type: String,
    pub data: Vec<u8>,
    /// A small JPEG picture of it. See [`file_limits`].
    pub preview: Option<Vec<u8>>,
    /// In pixels, as shown. Zero if it has none.
    pub width: u32,
    pub height: u32,
    pub duration_ms: u32,
}

impl From<NewFile> for beamspeak_core::NewFile {
    fn from(file: NewFile) -> Self {
        Self {
            name: file.name,
            media_type: file.media_type,
            data: file.data,
            preview: file.preview,
            width: file.width,
            height: file.height,
            duration_ms: file.duration_ms,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct FileLimits {
    /// How many can go along with one message, and the most bytes that any
    /// server takes of each.
    pub files: u32,
    pub bytes: u32,
    /// How long the longer side of a preview should be.
    pub preview_pixels: u32,
    pub preview_bytes: u32,
}

#[uniffi::export]
pub fn file_limits() -> FileLimits {
    FileLimits {
        files: beamspeak_core::MAX_FILES as u32,
        bytes: beamspeak_core::MAX_FILE_BYTES as u32,
        preview_pixels: beamspeak_core::PREVIEW_PIXELS,
        preview_bytes: beamspeak_core::MAX_PREVIEW_BYTES as u32,
    }
}

/// How many pixels a picture from someone else may have, given its size in
/// bytes. A few of those can claim to be a picture that no phone has the memory
/// for.
#[uniffi::export]
pub fn most_pixels(bytes: u64) -> u64 {
    beamspeak_core::most_pixels(bytes as usize)
}

/// By the name of a file, if nobody else knows.
#[uniffi::export]
pub fn media_type_of(name: String) -> String {
    beamspeak_core::media_type(&name).into()
}

/// How it goes with a file that was asked for.
#[derive(Clone, PartialEq, uniffi::Enum)]
pub enum FileState {
    Loading {
        percent: u8,
    },
    Here {
        data: Vec<u8>,
    },
    /// The server does not have it any more, or it was damaged.
    Gone,
}

impl From<beamspeak_core::FileState> for FileState {
    fn from(state: beamspeak_core::FileState) -> Self {
        match state {
            beamspeak_core::FileState::Loading(percent) => Self::Loading { percent },
            beamspeak_core::FileState::Here(data) => Self::Here {
                data: std::sync::Arc::unwrap_or_clone(data),
            },
            beamspeak_core::FileState::Gone => Self::Gone,
        }
    }
}

/// A message whose files are on their way.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Sending {
    /// For [`crate::Phone::cancel_sending`].
    pub id: u64,
    pub name: String,
    pub percent: u8,
}
