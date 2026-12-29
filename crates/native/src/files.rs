//! Files on this computer that people send, look at, play or save.

use std::collections::HashSet;
use std::io::{self, Cursor};
use std::path::{Path, PathBuf};
use std::{fs, iter};

use beamspeak_core::{
    Attachment, MAX_PREVIEW_BYTES, NewFile, PREVIEW_PIXELS, hex, media_type, most_pixels,
};
use image::codecs::jpeg::JpegEncoder;
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Rgb, RgbImage, RgbaImage};
use tempfile::TempDir;

/// For pictures of the user, which may still come from someone else.
const MOST_PIXELS: u64 = 256 << 20;

/// The name of a file and its size in bytes, or why it cannot be sent.
pub fn look(path: &Path) -> Result<(String, u64), String> {
    let name = path.file_name().unwrap_or(path.as_os_str());
    let name = name.to_string_lossy().into_owned();
    match fs::metadata(path) {
        Ok(it) if it.is_file() => Ok((name, it.len())),
        Ok(it) if it.is_dir() => Err(format!("{name} is a folder")),
        Ok(_) => Err(format!("{name} is not a file")),
        Err(err) => Err(format!("{name} cannot be read: {err}")),
    }
}

/// Gets a file ready to be sent.
pub fn read(path: &Path) -> Result<NewFile, String> {
    let (name, _) = look(path)?;
    let data = fs::read(path).map_err(|err| format!("{name} cannot be read: {err}"))?;
    let media_type = media_type(&name).into();
    Ok(describe(name, media_type, data))
}

/// The same for a picture from the clipboard, whatever its format.
pub fn read_picture(data: Vec<u8>) -> Result<NewFile, String> {
    let ending = match image::guess_format(&data) {
        Ok(ImageFormat::Jpeg) => "jpg",
        Ok(ImageFormat::Gif) => "gif",
        Ok(ImageFormat::WebP) => "webp",
        _ => "png",
    };
    let is_png = image::guess_format(&data).is_ok_and(|it| it == ImageFormat::Png);
    let data = if ending != "png" || is_png {
        data
    } else {
        let mut png = Cursor::new(Vec::new());
        let written = decode(&data, MOST_PIXELS).map(|it| it.write_to(&mut png, ImageFormat::Png));
        if !matches!(written, Some(Ok(()))) {
            return Err("this picture cannot be read".into());
        }
        png.into_inner()
    };
    let name = format!("picture.{ending}");
    let media_type = media_type(&name).into();
    Ok(describe(name, media_type, data))
}

fn describe(name: String, media_type: String, data: Vec<u8>) -> NewFile {
    let picture = media_type
        .starts_with("image/")
        .then(|| decode(&data, MOST_PIXELS));
    let picture = picture.flatten();
    let (width, height) = picture
        .as_ref()
        .map_or((0, 0), |it| (it.width(), it.height()));
    NewFile {
        preview: picture.and_then(preview),
        name,
        media_type,
        data,
        width,
        height,
        duration_ms: 0,
    }
}

/// A picture that someone sent, with its longer side no longer than this.
pub fn picture(data: &[u8], most: u32) -> Option<RgbaImage> {
    Some(shrink(decode(data, most_pixels(data.len()))?, most).into_rgba8())
}

/// Turned as the camera was, unless it claims to have more pixels than that.
fn decode(data: &[u8], most: u64) -> Option<DynamicImage> {
    let reader = ImageReader::new(Cursor::new(data)).with_guessed_format();
    let mut decoder = reader.ok()?.into_decoder().ok()?;
    let (width, height) = decoder.dimensions();
    if u64::from(width) * u64::from(height) > most {
        return None;
    }
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut picture = DynamicImage::from_decoder(decoder).ok()?;
    picture.apply_orientation(orientation);
    Some(picture)
}

fn shrink(picture: DynamicImage, most: u32) -> DynamicImage {
    match picture.width().max(picture.height()) > most {
        true => picture.thumbnail(most, most),
        false => picture,
    }
}

fn preview(picture: DynamicImage) -> Option<Vec<u8>> {
    let picture = shrink(picture, PREVIEW_PIXELS).into_rgba8();
    // JPEG knows no transparency.
    let on_white = RgbImage::from_fn(picture.width(), picture.height(), |x, y| {
        let [red, green, blue, alpha] = picture.get_pixel(x, y).0.map(u32::from);
        Rgb([red, green, blue].map(|it| ((it * alpha + 255 * (255 - alpha)) / 255) as u8))
    });
    [80, 60, 40, 20].into_iter().find_map(|quality| {
        let mut data = Vec::new();
        let encoder = JpegEncoder::new_with_quality(&mut data, quality);
        on_white.write_with_encoder(encoder).ok()?;
        (data.len() <= MAX_PREVIEW_BYTES).then_some(data)
    })
}

/// Writes what someone sent, and tells Windows that it came from others.
pub fn save(path: &Path, data: &[u8]) -> io::Result<()> {
    fs::write(path, data)?;
    if cfg!(windows) {
        let mut mark = path.as_os_str().to_owned();
        mark.push(":Zone.Identifier");
        // Not every file system can remember that.
        let _ = fs::write(mark, "[ZoneTransfer]\r\nZoneId=3\r\n");
    }
    Ok(())
}

/// Where people expect to find what they saved.
pub fn download_folder() -> PathBuf {
    let folder = dirs::download_dir().or_else(dirs::home_dir);
    folder.unwrap_or_default()
}

/// Where to save a file in this folder without replacing another, or one of
/// those that are about to be there.
pub fn free_path(folder: &Path, name: &str, taken: &HashSet<PathBuf>) -> PathBuf {
    let (start, ending) = match name.rsplit_once('.') {
        Some((start, ending)) => (start, format!(".{ending}")),
        None => (name, String::new()),
    };
    let others = (2..).map(|it| format!("{start} ({it}){ending}"));
    let mut paths = iter::once(name.to_string())
        .chain(others)
        .map(|it| folder.join(it));
    let free = paths.find(|it| !it.exists() && !taken.contains(it));
    free.expect("some number is free")
}

/// Has the system's player play what people sent. Forgets it when dropped.
#[derive(Default)]
pub struct Player(Option<TempDir>);

impl Player {
    pub fn play(&mut self, file: &Attachment, data: &[u8]) -> io::Result<()> {
        let path = self.put(file, data)?;
        open::that_detached(path)
    }

    fn put(&mut self, file: &Attachment, data: &[u8]) -> io::Result<PathBuf> {
        // The system goes by the ending, so the sender must not choose it.
        let Some(ending) = ending(&file.media_type) else {
            return Err(io::Error::other("this kind of file cannot be played"));
        };
        let folder = match self.0.take() {
            Some(folder) => folder,
            None => tempfile::Builder::new().prefix("beamspeak-").tempdir()?,
        };
        let path = folder
            .path()
            .join(format!("{}.{ending}", hex(&file.content.id)));
        self.0 = Some(folder);
        fs::write(&path, data)?;
        Ok(path)
    }
}

fn ending(media_type: &str) -> Option<&'static str> {
    Some(match media_type {
        "video/mp4" => "mp4",
        "video/webm" => "webm",
        "video/quicktime" => "mov",
        "audio/mpeg" => "mp3",
        "audio/mp4" | "audio/x-m4a" => "m4a",
        "audio/aac" => "aac",
        "audio/ogg" => "ogg",
        "audio/opus" => "opus",
        "audio/wav" | "audio/x-wav" => "wav",
        "audio/webm" => "weba",
        "audio/flac" => "flac",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use image::Rgba;

    use super::*;

    fn png(picture: &RgbaImage) -> Vec<u8> {
        let mut data = Cursor::new(Vec::new());
        picture.write_to(&mut data, ImageFormat::Png).unwrap();
        data.into_inner()
    }

    #[test]
    fn pictures_get_small_previews() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("Photo.PNG");
        // The left half is transparent.
        let large = RgbaImage::from_fn(2000, 1000, |x, y| match x < 1000 {
            true => Rgba([0, 0, 0, 0]),
            false => Rgba([(x * 7) as u8, (y * 13) as u8, (x * y) as u8, 255]),
        });
        fs::write(&path, png(&large)).unwrap();
        assert_eq!(look(&path).unwrap().0, "Photo.PNG");
        let file = read(&path).unwrap();
        assert_eq!((file.width, file.height), (2000, 1000));
        assert_eq!(file.media_type, "image/png");
        let preview = file.preview.unwrap();
        assert!(preview.len() <= MAX_PREVIEW_BYTES);
        let preview = picture(&preview, 5000).unwrap();
        assert_eq!(preview.dimensions(), (960, 480));
        assert!(preview.get_pixel(100, 100).0.iter().all(|it| *it > 250));
        assert_eq!(
            picture(&file.data, 100).unwrap().dimensions(),
            (100, 50),
            "smaller where there is less room"
        );
    }

    #[test]
    fn a_few_bytes_cannot_take_all_memory() {
        let gif = |side: u16| {
            let [low, high] = side.to_le_bytes();
            let start = [low, high, low, high, 0x80, 0, 0, 0, 0, 0, 255, 255, 255];
            let picture = b"\x2c\0\0\0\0\x01\0\x01\0\0\x02\x02\x44\x01\0\x3b";
            [b"GIF89a", &start[..], picture].concat()
        };
        assert_eq!(picture(&gif(100), 10).unwrap().dimensions(), (10, 10));
        assert_eq!(picture(&gif(u16::MAX), 10), None);
        assert_eq!(
            describe("a.gif".into(), "image/gif".into(), gif(u16::MAX)).width,
            0
        );
    }

    #[test]
    fn other_files_are_sent_as_they_are() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("fake.jpg");
        fs::write(&path, "no picture").unwrap();
        let file = read(&path).unwrap();
        assert_eq!((file.width, file.preview), (0, None));
        assert_eq!(file.data, b"no picture");
        assert!(look(folder.path()).unwrap_err().ends_with("is a folder"));
        assert!(read(&folder.path().join("missing")).is_err());
    }

    #[test]
    fn pasted_pictures_are_of_a_kind_that_others_can_show() {
        let small = RgbaImage::from_pixel(4, 3, Rgba([1, 2, 3, 255]));
        let mut bitmap = Cursor::new(Vec::new());
        small.write_to(&mut bitmap, ImageFormat::Bmp).unwrap();
        let file = read_picture(bitmap.into_inner()).unwrap();
        assert_eq!(
            (&*file.name, &*file.media_type),
            ("picture.png", "image/png")
        );
        assert_eq!(picture(&file.data, 100).unwrap(), small);
        let same = read_picture(png(&small)).unwrap();
        assert_eq!(same.data, png(&small));
        assert!(read_picture(b"nothing".to_vec()).is_err());
    }

    #[test]
    fn saving_replaces_nothing() {
        let folder = tempfile::tempdir().unwrap();
        let mut names = Vec::new();
        for _ in 0..3 {
            let path = free_path(folder.path(), "a.b.txt", &HashSet::new());
            save(&path, b"text").unwrap();
            names.push(path.file_name().unwrap().to_owned());
        }
        assert_eq!(names, ["a.b.txt", "a.b (2).txt", "a.b (3).txt"]);
        let taken = HashSet::from([folder.path().join("none")]);
        assert!(free_path(folder.path(), "none", &taken).ends_with("none (2)"));
    }

    #[test]
    fn only_what_can_be_played_is_opened() {
        for it in ["text/html", "image/png", "application/x-sh", "video/x-msi"] {
            assert_eq!(ending(it), None);
        }
        assert_eq!(ending("video/mp4"), Some("mp4"));
    }
}
