//! Files that people send along with their messages.

mod photos;
mod pieces;
mod sizes;
mod transfers;

use std::fmt;
use std::sync::Arc;

use beamspeak_protocol as pb;
use beamspeak_protocol::{MAX_FILE_BYTES, MAX_FILES};

use photos::without_metadata;
pub use sizes::{is_huge, most_pixels};
pub(crate) use transfers::{Event, Transfers};

/// Previews may have this size. Smaller pictures need none.
pub const MAX_PREVIEW_BYTES: usize = 256 * 1024;
/// How long the longer side of a preview should be, in pixels.
pub const PREVIEW_PIXELS: u32 = 960;
/// Neither names of files nor extensions should be longer.
const MAX_NAME_BYTES: usize = 200;
const MAX_MEDIA_TYPE: usize = 100;

pub type FileId = [u8; 16];

/// Something that a server keeps encrypted.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct StoredFile {
    pub id: FileId,
    key: pieces::Key,
    /// In bytes, once it is decrypted.
    pub size: u64,
}

impl fmt::Debug for StoredFile {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "StoredFile({}, {})", crate::hex(&self.id), self.size)
    }
}

impl StoredFile {
    fn read(file: &pb::File) -> Option<Self> {
        Some(Self {
            id: file.id.as_ref().try_into().ok()?,
            key: file.key.as_ref().try_into().ok()?,
            size: Some(file.size).filter(|it| *it <= MAX_FILE_BYTES)?,
        })
    }

    fn write(&self) -> pb::File {
        pb::File {
            id: self.id.to_vec().into(),
            key: self.key.to_vec().into(),
            size: self.size,
        }
    }
}

/// How to show a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    Image,
    Video,
    Sound,
    /// Only to be saved.
    Other,
}

/// A file of a message. All of it is what the sender says.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Attachment {
    /// The URL of the server that has it, and the channel it was sent to.
    pub server: String,
    pub scope: String,
    pub content: StoredFile,
    /// A small JPEG or PNG picture of it.
    pub preview: Option<StoredFile>,
    pub name: String,
    pub media_type: String,
    /// In pixels. Zero if that is not known.
    pub width: u32,
    pub height: u32,
    pub duration_ms: u32,
}

impl Attachment {
    fn read(file: &pb::Attachment, server: &str, scope: &str) -> Option<Self> {
        let preview = file.preview.as_ref().and_then(StoredFile::read);
        Some(Self {
            server: server.into(),
            scope: scope.into(),
            content: StoredFile::read(file.content.as_ref()?)?,
            preview: preview.filter(|it| it.size <= MAX_PREVIEW_BYTES as u64),
            name: clean_name(&file.name),
            media_type: file.media_type.to_ascii_lowercase(),
            width: file.width,
            height: file.height,
            duration_ms: file.duration_ms,
        })
    }

    pub(crate) fn write(&self) -> pb::Attachment {
        pb::Attachment {
            content: Some(self.content.write()),
            preview: self.preview.as_ref().map(StoredFile::write),
            name: self.name.clone(),
            media_type: self.media_type.clone(),
            width: self.width,
            height: self.height,
            duration_ms: self.duration_ms,
        }
    }

    pub fn kind(&self) -> FileKind {
        kind(&self.media_type)
    }

    /// What to load without being asked to, to show it inline.
    pub fn glimpse(&self) -> Option<&StoredFile> {
        let is_small = self.content.size <= MAX_PREVIEW_BYTES as u64;
        let whole = (self.kind() == FileKind::Image && is_small).then_some(&self.content);
        self.preview.as_ref().or(whole)
    }

    /// How large to show it within these bounds, never larger than it is.
    pub fn fit(&self, width: f32, height: f32) -> (f32, f32) {
        if self.width == 0 || self.height == 0 {
            let width = width.min(height * 1.5);
            return (width, width / 1.5);
        }
        let (own_width, own_height) = (self.width as f32, self.height as f32);
        let scale = (width / own_width).min(height / own_height).min(1.0);
        // Very long ones would be hard to hit.
        let side = |it: f32, most: f32| (it * scale).clamp(24.0_f32.min(most), most);
        (side(own_width, width), side(own_height, height))
    }

    /// Such as "1.4 MB", or "0:12, 1.4 MB".
    pub fn describe(&self) -> String {
        let size = file_size(self.content.size);
        match self.duration_ms / 1000 {
            0 => size,
            seconds => format!("{}:{:02}, {size}", seconds / 60, seconds % 60),
        }
    }
}

/// Reads what a message says of its files.
pub(crate) fn read(files: &[pb::Attachment], server: &str, scope: &str) -> Vec<Attachment> {
    let files = files.iter().take(MAX_FILES);
    files
        .filter_map(|it| Attachment::read(it, server, scope))
        .collect()
}

/// The ids of everything these files consist of.
pub(crate) fn ids(files: &[pb::Attachment]) -> Vec<pb::Bytes> {
    let parts = files.iter().flat_map(|it| [&it.content, &it.preview]);
    parts.flatten().map(|it| it.id.clone()).collect()
}

fn kind(media_type: &str) -> FileKind {
    match media_type {
        // Pages and drawings that could load or run something are not here.
        "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/avif" | "image/heic"
        | "image/heif" => FileKind::Image,
        "video/mp4" | "video/webm" | "video/quicktime" => FileKind::Video,
        "audio/mpeg" | "audio/mp4" | "audio/aac" | "audio/ogg" | "audio/opus" | "audio/wav"
        | "audio/x-wav" | "audio/webm" | "audio/flac" | "audio/x-m4a" => FileKind::Sound,
        _ => FileKind::Other,
    }
}

/// By the ending of its name, for those that nobody else knows the type of.
pub fn media_type(name: &str) -> &'static str {
    let ending = name.rsplit_once('.').map(|(_, it)| it.to_ascii_lowercase());
    match ending.as_deref().unwrap_or_default() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "heic" => "image/heic",
        "heif" => "image/heif",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "aac" => "audio/aac",
        "ogg" | "oga" => "audio/ogg",
        "opus" => "audio/opus",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        "pdf" => "application/pdf",
        "txt" => "text/plain",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
}

pub fn file_size(bytes: u64) -> String {
    const KB: f64 = 1000.0;
    let bytes_shown = bytes as f64;
    match bytes_shown {
        it if it < KB => format!("{bytes} B"),
        it if it < 999.5 * KB => format!("{:.0} KB", it / KB),
        it if it < 999.5 * KB * KB => format!("{:.1} MB", it / KB / KB),
        it => format!("{:.1} GB", it / KB / KB / KB),
    }
}

/// Something to save a file as anywhere. Characters that turn the direction of
/// writing could disguise its ending.
fn clean_name(name: &str) -> String {
    let is_bad = |it: char| {
        it.is_control()
            || matches!(it, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
            || matches!(it, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}')
            || matches!(
                it,
                '\u{2060}'..='\u{2069}' | '\u{feff}' | '\u{2028}' | '\u{2029}'
            )
    };
    let clean = name.replace(is_bad, "_");
    let clean = clean.trim_matches(|it: char| it == '.' || it.is_whitespace());
    let (start, ending) = match clean.rsplit_once('.') {
        Some((start, ending)) if ending.len() <= 16 => (start, format!(".{ending}")),
        _ => (clean, String::new()),
    };
    let room = MAX_NAME_BYTES - ending.len();
    let end = (0..=room.min(start.len())).rfind(|it| start.is_char_boundary(*it));
    match &start[..end.unwrap_or_default()] {
        "" => format!("file{ending}"),
        start => format!("{start}{ending}"),
    }
}

/// A file that the user wants to send.
#[derive(Clone, PartialEq, Default)]
pub struct NewFile {
    pub name: String,
    pub media_type: String,
    pub data: Vec<u8>,
    /// A small JPEG or PNG picture of it, up to [`MAX_PREVIEW_BYTES`].
    pub preview: Option<Vec<u8>>,
    /// In pixels, as shown. Zero if it has none.
    pub width: u32,
    pub height: u32,
    pub duration_ms: u32,
}

impl fmt::Debug for NewFile {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "NewFile({}, {})", self.name, self.data.len())
    }
}

/// How it goes with a file that was asked for.
#[derive(Clone, PartialEq)]
pub enum FileState {
    /// How many percent are there.
    Loading(u8),
    Here(Arc<Vec<u8>>),
    /// The server does not have it any more, or it was damaged.
    Gone,
}

impl fmt::Debug for FileState {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Loading(percent) => write!(out, "Loading({percent})"),
            Self::Here(data) => write!(out, "Here({})", data.len()),
            Self::Gone => out.write_str("Gone"),
        }
    }
}

/// See [`crate::Client::load_file`].
#[derive(Debug, Clone, PartialEq)]
pub struct Loaded {
    pub id: FileId,
    pub state: FileState,
}

/// A message whose files are on their way to the server.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Sending {
    /// For [`crate::Client::cancel_sending`].
    pub id: u64,
    /// What it is, such as "photo.jpg" or "3 files".
    pub name: String,
    pub percent: u8,
}

/// The files that belong into the message, and what has to get to the server
/// before.
pub(crate) type Prepared = (Vec<pb::Attachment>, Vec<(StoredFile, Arc<Vec<u8>>)>);

/// Encrypts nothing yet, but decides how.
pub(crate) fn prepare(files: Vec<NewFile>, most: u64) -> Result<Prepared, String> {
    if files.len() > MAX_FILES {
        return Err(format!("a message can have {MAX_FILES} files"));
    }
    let (mut described, mut parts) = (Vec::new(), Vec::new());
    for file in files {
        let name = clean_name(&file.name);
        check(&name, file.data.len() as u64, most)?;
        let Some(data) = without_metadata(file.data) else {
            return Err(format!("{name} is damaged"));
        };
        let mut store = |data: Vec<u8>| {
            let mut random = [0; 48];
            getrandom::fill(&mut random).map_err(|_| "no randomness")?;
            let (id, key) = random.split_at(16);
            let stored = StoredFile {
                id: id.try_into().expect("16 bytes"),
                key: key.try_into().expect("32 bytes"),
                size: data.len() as u64,
            };
            let written = stored.write();
            parts.push((stored, Arc::new(data)));
            Ok::<_, String>(written)
        };
        let is_type = |it: &String| {
            it.len() <= MAX_MEDIA_TYPE
                && it.contains('/')
                && it.bytes().all(|it| it.is_ascii_graphic())
        };
        let media_type = Some(file.media_type).filter(is_type);
        let media_type = media_type.unwrap_or_else(|| self::media_type(&name).into());
        let is_small = kind(&media_type) == FileKind::Image && data.len() <= MAX_PREVIEW_BYTES;
        let preview = file.preview.filter(|it| it.len() <= MAX_PREVIEW_BYTES);
        let preview = preview.filter(|_| !is_small).and_then(without_metadata);
        described.push(pb::Attachment {
            content: Some(store(data)?),
            preview: preview.map(&mut store).transpose()?,
            media_type,
            name,
            width: file.width,
            height: file.height,
            duration_ms: file.duration_ms,
        });
    }
    Ok((described, parts))
}

/// `most` is what the server allows. Zero for no files at all.
pub(crate) fn check(name: &str, size: u64, most: u64) -> Result<(), String> {
    match most {
        0 => Err("you cannot send files here".into()),
        most if size > most => Err(format!(
            "{name} is too large. Files can have up to {} MB",
            most / 1024 / 1024
        )),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_cannot_mislead() {
        assert_eq!(clean_name("photo 1.jpg"), "photo 1.jpg");
        assert_eq!(clean_name("../../.bashrc"), "_.._.bashrc");
        assert_eq!(clean_name("invoice\u{202e}fdp.exe"), "invoice_fdp.exe");
        assert_eq!(clean_name(" .. "), "file");
        let long = clean_name(&format!("{}.png", "ä".repeat(200)));
        assert!(long.len() <= MAX_NAME_BYTES && long.ends_with("ä.png"));
        assert_eq!(clean_name("con\u{0}\n.txt"), "con__.txt");
    }

    #[test]
    fn only_harmless_kinds_are_shown() {
        for it in [
            "image/svg+xml",
            "text/html",
            "application/pdf",
            "image/tiff",
        ] {
            assert_eq!(kind(it), FileKind::Other);
        }
        assert_eq!(kind(media_type("Photo.JPG")), FileKind::Image);
        assert_eq!(media_type("noending"), "application/octet-stream");
    }

    #[test]
    fn sizes_are_short() {
        let sizes = [0, 999, 1000, 1_400_000, 26_214_400, 5_368_709_120];
        let shown = ["0 B", "999 B", "1 KB", "1.4 MB", "26.2 MB", "5.4 GB"];
        assert_eq!(sizes.map(file_size), shown);
    }

    #[test]
    fn small_pictures_need_no_preview() {
        let file = |name: &str, size: usize| NewFile {
            name: name.into(),
            data: vec![1; size],
            preview: Some(vec![2; 100]),
            ..Default::default()
        };
        let files = vec![
            file("a.png", 500),
            file("b.png", 300_000),
            file("c.pdf", 500),
        ];
        let (described, parts) = prepare(files, MAX_FILE_BYTES).unwrap();
        let has: Vec<_> = described.iter().map(|it| it.preview.is_some()).collect();
        assert_eq!(has, [false, true, true]);
        assert_eq!(parts.len(), 5);
        assert_eq!(ids(&described).len(), 5);
        let read = read(&described, "ws://a", "lobby");
        assert_eq!(read[0].glimpse(), Some(&read[0].content));
        assert_eq!(read[1].glimpse(), read[1].preview.as_ref());
        assert_eq!(
            read.iter().map(Attachment::write).collect::<Vec<_>>(),
            described
        );

        assert!(
            prepare(vec![file("a", 11)], 10)
                .unwrap_err()
                .contains("too large")
        );
        assert!(prepare(vec![file("a", 1)], 0).is_err());
        assert!(prepare(vec![file("a", 1); 11], 10).is_err());
    }

    #[test]
    fn pictures_fit_and_stay_reachable() {
        let mut files = read(&prepare(vec![NewFile::default()], 1).unwrap().0, "", "");
        let mut fit = |width, height| {
            (files[0].width, files[0].height) = (width, height);
            files[0].fit(400.0, 300.0)
        };
        assert_eq!(fit(4000, 3000), (400.0, 300.0));
        assert_eq!(fit(100, 50), (100.0, 50.0));
        assert_eq!(fit(1000, 4000), (75.0, 300.0));
        assert_eq!(fit(u32::MAX, 1), (400.0, 24.0));
        assert_eq!(fit(0, 0), (400.0, 400.0 / 1.5));
    }
}
