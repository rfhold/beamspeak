//! How large pictures say they are. A few bytes can claim to be a picture that
//! nobody has the memory for.

use super::MAX_PREVIEW_BYTES;

/// How many pixels a picture from someone else may have, given its size in
/// bytes. What small files have is shown without the user asking for it.
pub fn most_pixels(bytes: usize) -> u64 {
    match bytes <= MAX_PREVIEW_BYTES {
        true => 16 << 20,
        false => 64 << 20,
    }
}

/// Whether a picture claims to have more than that. Only for those whose
/// decoder does not say so before it begins.
pub fn is_huge(data: &[u8]) -> bool {
    pixels(data).is_some_and(|it| it > most_pixels(data.len()))
}

fn pixels(data: &[u8]) -> Option<u64> {
    let number = |at: usize, bytes: usize| {
        let bytes = data.get(at..at.checked_add(bytes)?)?.iter();
        Some(bytes.fold(0, |sum, it| sum << 8 | u64::from(*it)))
    };
    let little = |at: usize, bytes: usize| {
        let bytes = data.get(at..at.checked_add(bytes)?)?.iter();
        Some(bytes.rev().fold(0, |sum, it| sum << 8 | u64::from(*it)))
    };
    if data.starts_with(b"\x89PNG") {
        Some(number(16, 4)? * number(20, 4)?)
    } else if data.starts_with(b"GIF8") {
        Some(little(6, 2)? * little(8, 2)?)
    } else if data.starts_with(b"RIFF") {
        match data.get(12..16)? {
            b"VP8X" => Some((little(24, 3)? + 1) * (little(27, 3)? + 1)),
            b"VP8L" => {
                let sides = little(21, 4)?;
                Some(((sides & 0x3fff) + 1) * ((sides >> 14 & 0x3fff) + 1))
            }
            _ => Some((little(26, 2)? & 0x3fff) * (little(28, 2)? & 0x3fff)),
        }
    } else if data.starts_with(&[0xff, 0xd8]) {
        let mut at = 2;
        loop {
            match number(at, 2)? {
                0xffff => at += 1,
                0xffc4 | 0xffc8 | 0xffcc => at += 2 + number(at + 2, 2)? as usize,
                0xffc0..=0xffcf => return Some(number(at + 5, 2)? * number(at + 7, 2)?),
                0xff01 | 0xffd0..=0xffd8 => at += 2,
                0xff00.. => at += 2 + number(at + 2, 2)? as usize,
                _ => return None,
            }
        }
    } else if data.get(4..8) == Some(b"ftyp") {
        // Large ones consist of several, and the whole is the largest.
        let sizes = data.windows(4).enumerate().filter(|(_, it)| it == b"ispe");
        let sizes = sizes.filter_map(|(at, _)| Some(number(at + 8, 4)? * number(at + 12, 4)?));
        sizes.max()
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_say_how_large_they_are() {
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0\0\x01\0\0\0\0\x10";
        assert_eq!(pixels(png), Some(256 * 16));
        let mut gif = b"GIF89a\x10\0\x02\0".to_vec();
        assert_eq!(pixels(&gif), Some(32));
        assert!(!is_huge(&gif));
        gif[6..10].fill(0xff);
        assert!(is_huge(&gif));
        let jpeg = b"\xff\xd8\xff\xe0\0\x04ab\xff\xff\xc2\0\x11\x08\x01\0\0\x20";
        assert_eq!(pixels(jpeg), Some(256 * 32));
        let webp = b"RIFF\0\0\0\0WEBPVP8X\x0a\0\0\0\0\0\0\0\x0f\0\0\x1f\0\0";
        assert_eq!(pixels(webp), Some(16 * 32));
        let webp = b"RIFF\0\0\0\0WEBPVP8L\x05\0\0\0\x2f\x0f\xc0\x07\0";
        assert_eq!(pixels(webp), Some(16 * 32));
        let avif = b"\0\0\0\x08ftyp\0\0\0\x14ispe\0\0\0\0\0\0\0\x20\0\0\0\x10";
        assert_eq!(pixels(avif), Some(32 * 16));
        for cut in 0..jpeg.len() {
            pixels(&jpeg[..cut]);
        }
        assert_eq!(pixels(b"something else"), None);
    }
}
