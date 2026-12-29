//! Removes what cameras write into pictures and videos besides the picture,
//! such as where it was taken. The picture itself stays as it is.

use std::collections::HashSet;
use std::ops::Range;

/// `None` if it claims to be such a file but cannot be read as one, so nobody
/// can say what is in it. Other kinds of files stay as they are.
pub fn without_metadata(data: Vec<u8>) -> Option<Vec<u8>> {
    if data.starts_with(&[0xff, 0xd8, 0xff]) {
        jpeg(&data)
    } else if data.starts_with(PNG) {
        png(&data)
    } else if data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP") {
        webp(&data)
    } else if data.get(4..8) == Some(b"ftyp") {
        movie(data)
    } else if data.starts_with(JXL) {
        jxl(&data)
    } else if Tiff::read(&data).is_some() {
        raw(data)
    } else {
        Some(data)
    }
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
const JXL: &[u8] = b"\0\0\0\x0cJXL \r\n\x87\n";

fn u16_at(data: &[u8], at: usize) -> Option<usize> {
    let bytes = data.get(at..at.checked_add(2)?)?;
    Some(u16::from_be_bytes(bytes.try_into().ok()?).into())
}

fn u32_at(data: &[u8], at: usize) -> Option<usize> {
    let bytes = data.get(at..at.checked_add(4)?)?;
    usize::try_from(u32::from_be_bytes(bytes.try_into().ok()?)).ok()
}

/// As many bytes as it says.
fn number_at(data: &[u8], at: usize, bytes: usize) -> Option<usize> {
    let bytes = data.get(at..at.checked_add(bytes)?)?;
    let number = bytes
        .iter()
        .try_fold(0u64, |sum, it| Some(sum.checked_mul(256)? + u64::from(*it)));
    usize::try_from(number?).ok()
}

/// What cameras write their notes in, and their raw pictures.
struct Tiff<'a> {
    data: &'a [u8],
    little: bool,
}

impl<'a> Tiff<'a> {
    fn read(data: &'a [u8]) -> Option<Self> {
        let little = match data.get(..4)? {
            b"II*\0" => true,
            b"MM\0*" => false,
            _ => return None,
        };
        Some(Self { data, little })
    }

    fn number(&self, at: usize, bytes: usize) -> Option<usize> {
        if !self.little {
            return number_at(self.data, at, bytes);
        }
        let bytes = self.data.get(at..at.checked_add(bytes)?)?.iter().rev();
        Some(bytes.fold(0, |sum, it| sum << 8 | usize::from(*it)))
    }

    /// Where the entries of a list are, and where it ends.
    fn entries(&self, list: usize) -> Option<(impl Iterator<Item = usize> + use<>, usize)> {
        let count = self.number(list, 2)?;
        let entries = (0..count).map(move |it| list + 2 + 12 * it);
        Some((entries, list + 2 + 12 * count))
    }

    fn value(&self, entry: usize) -> Option<Range<usize>> {
        let wide = match self.number(entry + 2, 2)? {
            3 | 8 => 2,
            4 | 9 | 11 | 13 => 4,
            5 | 10 | 12 => 8,
            _ => 1,
        };
        let size = self.number(entry + 4, 4)?.checked_mul(wide)?;
        let from = match size {
            0..=4 => entry + 8,
            _ => self.number(entry + 8, 4)?,
        };
        Some(from..from.checked_add(size)?)
    }
}

/// Positions in these are counted from the start too.
fn raw(data: Vec<u8>) -> Option<Vec<u8>> {
    let tiff = Tiff::read(&data)?;
    let mut wiped = Vec::new();
    let mut list = tiff.number(4, 4)?;
    for _ in 0..MAX_LISTS {
        if list == 0 {
            break;
        }
        let (entries, end) = tiff.entries(list)?;
        for entry in entries {
            match tiff.number(entry, 2)? {
                // Where it was taken.
                0x8825 => {
                    for entry in tiff.entries(tiff.number(entry + 8, 4)?)?.0 {
                        wiped.extend([tiff.value(entry)?, entry..entry + 12]);
                    }
                }
                // Notes in the formats of other programs, which may repeat it.
                0x02bc | 0x83bb | 0x8649 => wiped.push(tiff.value(entry)?),
                _ => {}
            }
        }
        list = tiff.number(end, 4)?;
    }
    wipe(data, wiped)
}

/// How many pictures a file may have in it.
const MAX_LISTS: usize = 1000;

/// `None` if that is more than there can be, as with places named repeatedly.
fn wipe(mut data: Vec<u8>, ranges: Vec<Range<usize>>) -> Option<Vec<u8>> {
    let sizes = ranges.iter().map(|it| it.len());
    let total = sizes.fold(0, usize::saturating_add);
    if total > data.len() {
        return None;
    }
    for range in ranges {
        data.get_mut(range)?.fill(0);
    }
    Some(data)
}

/// How to turn the picture, from the metadata of a camera. 1 for not at all.
fn orientation(tiff: &[u8]) -> u16 {
    let find = || {
        let tiff = Tiff::read(tiff)?;
        let (mut entries, _) = tiff.entries(tiff.number(4, 4)?)?;
        let entry = entries.find(|it| tiff.number(*it, 2) == Some(0x0112))?;
        u16::try_from(tiff.number(entry + 8, 2)?).ok()
    };
    find().filter(|it| (1..=8).contains(it)).unwrap_or(1)
}

/// Metadata that says nothing else.
fn only_orientation(orientation: u16) -> Vec<u8> {
    let mut tiff = b"MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01".to_vec();
    tiff.extend(orientation.to_be_bytes());
    tiff.extend([0; 6]);
    tiff
}

fn jpeg(data: &[u8]) -> Option<Vec<u8>> {
    const EXIF: &[u8] = b"Exif\0\0";
    let mut clean = data[..2].to_vec();
    let mut at = 2;
    loop {
        // Any number of these may come before a marker.
        while data.get(at..at + 2)? == [0xff, 0xff] {
            at += 1;
        }
        let [0xff, marker] = *data.get(at..at + 2)? else {
            return None;
        };
        if marker == 0xd9 {
            // Phones put more pictures and even videos behind the end.
            clean.extend([0xff, 0xd9]);
            return Some(clean);
        }
        let end = at + 2 + u16_at(data, at + 2)?;
        let content = data.get(at + 4..end)?;
        match marker {
            0xe1 if content.starts_with(EXIF) => {
                let turned = orientation(&content[EXIF.len()..]);
                if turned != 1 {
                    let exif = [EXIF, &only_orientation(turned)].concat();
                    clean.extend([0xff, 0xe1]);
                    clean.extend((exif.len() as u16 + 2).to_be_bytes());
                    clean.extend(exif);
                }
            }
            // The colors depend on these.
            0xe2 if content.starts_with(b"ICC_PROFILE\0") => clean.extend(&data[at..end]),
            0xe0 | 0xee => clean.extend(&data[at..end]),
            0xe1..=0xef | 0xfe => {}
            _ => clean.extend(&data[at..end]),
        }
        at = end;
        if marker == 0xda {
            let rest = &data[at..];
            let is_marker = |it: &[u8]| it[0] == 0xff && !matches!(it[1], 0 | 0xd0..=0xd7 | 0xff);
            let Some(length) = rest.windows(2).position(is_marker) else {
                // Cut off, but most programs still show what is there.
                clean.extend(rest);
                return Some(clean);
            };
            clean.extend(&rest[..length]);
            at += length;
        }
    }
}

fn png(data: &[u8]) -> Option<Vec<u8>> {
    let mut clean = PNG.to_vec();
    let mut at = PNG.len();
    loop {
        let end = at.checked_add(12)?.checked_add(u32_at(data, at)?)?;
        let chunk = data.get(at..end)?;
        let name = &chunk[4..8];
        if !matches!(name, b"tEXt" | b"zTXt" | b"iTXt" | b"eXIf" | b"tIME") {
            clean.extend(chunk);
        }
        if name == b"IEND" {
            return Some(clean);
        }
        at = end;
    }
}

fn webp(data: &[u8]) -> Option<Vec<u8>> {
    let mut clean = data[..12].to_vec();
    let mut at = 12;
    let mut features = None;
    while at < data.len() {
        let length = data.get(at + 4..at + 8)?.try_into().ok()?;
        let length = usize::try_from(u32::from_le_bytes(length)).ok()?;
        let content = data.get(at + 8..(at + 8).checked_add(length)?)?;
        let name = &data[at..at + 4];
        let mut add = |content: &[u8]| {
            clean.extend(name);
            clean.extend((content.len() as u32).to_le_bytes());
            clean.extend(content);
            clean.resize(clean.len().next_multiple_of(2), 0);
        };
        match name {
            b"XMP " => {}
            b"EXIF" => {
                let tiff = content.strip_prefix(b"Exif\0\0").unwrap_or(content);
                let turned = orientation(tiff);
                if turned != 1 {
                    add(&only_orientation(turned));
                    if let Some(at) = features {
                        clean[at] |= 8;
                    }
                }
            }
            b"VP8X" if !content.is_empty() => {
                add(content);
                let at = clean.len() - content.len().next_multiple_of(2);
                clean[at] &= !(8 | 4);
                features = Some(at);
            }
            _ => add(content),
        }
        at += 8 + length.next_multiple_of(2);
    }
    let size = u32::try_from(clean.len() - 8).ok()?;
    clean[4..8].copy_from_slice(&size.to_le_bytes());
    Some(clean)
}

/// A part of a movie, or of a picture that is stored like one.
struct Part {
    name: [u8; 4],
    /// Where its name is.
    named: usize,
    content: Range<usize>,
}

fn parts(data: &[u8], within: Range<usize>) -> Option<Vec<Part>> {
    let mut parts = Vec::new();
    let mut at = within.start;
    // Some end with four zeros.
    while at + 8 <= within.end {
        let (start, size) = match u32_at(data, at)? {
            0 => (at + 8, within.end - at),
            1 => (at + 16, number_at(data, at + 8, 8)?),
            size => (at + 8, size),
        };
        let end = at.checked_add(size).filter(|it| *it <= within.end)?;
        parts.push(Part {
            name: data[at + 4..at + 8].try_into().ok()?,
            named: at + 4,
            content: (start <= end).then_some(start..end)?,
        });
        at = end;
    }
    Some(parts)
}

fn find(data: &[u8], within: &Range<usize>, name: &[u8; 4]) -> Option<Range<usize>> {
    let mut parts = parts(data, within.clone())?.into_iter();
    parts.find(|it| it.name == *name).map(|it| it.content)
}

fn jxl(data: &[u8]) -> Option<Vec<u8>> {
    let parts = parts(data, 0..data.len())?.into_iter();
    let is_note = |name: &[u8; 4]| matches!(name, b"Exif" | b"xml " | b"jumb" | b"brob");
    let kept = parts.filter(|it| !is_note(&it.name));
    let kept: Vec<_> = kept.map(|it| &data[it.named - 4..it.content.end]).collect();
    Some(kept.concat())
}

/// Positions in these files are counted from the start, so nothing may move.
fn movie(mut data: Vec<u8>) -> Option<Vec<u8>> {
    // What to overwrite, and what to declare as unused.
    let (mut wiped, mut unused) = (Vec::new(), Vec::new());
    let is_note = |name: &[u8; 4]| matches!(name, b"udta" | b"meta" | b"uuid");
    for part in parts(&data, 0..data.len())? {
        match &part.name {
            b"meta" => wiped.extend(items(&data, &part.content)?),
            b"uuid" => unused.push(part),
            b"moov" => {
                for part in parts(&data, part.content)? {
                    if is_note(&part.name) {
                        unused.push(part);
                    } else if part.name == *b"trak" {
                        // Some cameras write a position for every second.
                        if let Some(samples) = notes(&data, &part.content)? {
                            wiped.extend(samples);
                            unused.push(part);
                            continue;
                        }
                        let parts = parts(&data, part.content)?.into_iter();
                        unused.extend(parts.filter(|it| is_note(&it.name)));
                    }
                }
            }
            _ => {}
        }
    }
    data = wipe(data, wiped)?;
    for part in unused {
        data[part.named..part.named + 4].copy_from_slice(b"free");
        data[part.content].fill(0);
    }
    Some(data)
}

/// Where a track has its samples, if they are neither picture nor sound.
fn notes(data: &[u8], track: &Range<usize>) -> Option<Option<Vec<Range<usize>>>> {
    let media = find(data, track, b"mdia")?;
    let handler = find(data, &media, b"hdlr")?.start + 8;
    if data.get(handler..handler + 4)? != b"meta" {
        return Some(None);
    }
    let table = find(data, &find(data, &media, b"minf")?, b"stbl")?;
    let start = |name| Some(find(data, &table, name)?.start + 4);
    let sizes = start(b"stsz")?;
    let (same, samples) = (u32_at(data, sizes)?, u32_at(data, sizes + 4)?);
    let (chunks, wide) = match start(b"stco") {
        Some(at) => (at, 4),
        None => (start(b"co64")?, 8),
    };
    let runs = start(b"stsc")?;
    let mut run = 0;
    let mut ranges = Vec::new();
    let mut sample = 0;
    for chunk in 0..u32_at(data, chunks)? {
        while run + 1 < u32_at(data, runs)? && u32_at(data, runs + 4 + 12 * (run + 1))? <= chunk + 1
        {
            run += 1;
        }
        let from = number_at(data, chunks + 4 + wide * chunk, wide)?;
        let count = u32_at(data, runs + 8 + 12 * run)?.min(samples - sample);
        let mut length = same.checked_mul(count)?;
        if same == 0 {
            for sample in sample..sample + count {
                length = length.checked_add(u32_at(data, sizes + 8 + 4 * sample)?)?;
            }
        }
        sample += count;
        ranges.push(from..from.checked_add(length)?);
    }
    Some(Some(ranges))
}

/// Where a picture has notes about itself.
fn items(data: &[u8], meta: &Range<usize>) -> Option<Vec<Range<usize>>> {
    // Unlike others, it begins with a version.
    let meta = meta.start + 4..meta.end;
    let (Some(infos), Some(places)) = (find(data, &meta, b"iinf"), find(data, &meta, b"iloc"))
    else {
        return Some(Vec::new());
    };
    let counted = if data.get(infos.start)? == &0 { 2 } else { 4 };
    let mut notes = HashSet::new();
    for info in parts(data, infos.start + 4 + counted..infos.end)? {
        let at = info.content.start;
        let wide = match data.get(at)? {
            2 => 2,
            3 => 4,
            _ => continue,
        };
        let name = at + 4 + wide + 2;
        if matches!(data.get(name..name + 4)?, b"Exif" | b"mime") {
            notes.insert(number_at(data, at + 4, wide)?);
        }
    }

    let version = *data.get(places.start)?;
    let bytes = u16_at(data, places.start + 4)?;
    let nibble = |shift: usize| (bytes >> shift) & 15;
    let (offset, length, base) = (nibble(12), nibble(8), nibble(4));
    let index = if version == 0 { 0 } else { nibble(0) };
    let wide = if version < 2 { 2 } else { 4 };
    let mut at = places.start + 6;
    let count = number_at(data, at, wide)?;
    at += wide;
    let mut ranges = Vec::new();
    for _ in 0..count {
        let is_note = notes.contains(&number_at(data, at, wide)?);
        at += wide;
        let mut inside = false;
        if version > 0 {
            inside = u16_at(data, at)? & 15 == 1;
            at += 2;
        }
        let mut from = number_at(data, at + 2, base)?;
        if inside {
            from = from.checked_add(find(data, &meta, b"idat")?.start)?;
        }
        at += 2 + base;
        let extents = u16_at(data, at)?;
        at += 2;
        // Without a length it would be the whole file.
        if extents > 0 && length == 0 {
            if is_note {
                return None;
            }
            at += extents * (index + offset);
            continue;
        }
        for _ in 0..extents {
            let from = from.checked_add(number_at(data, at + index, offset)?)?;
            let size = number_at(data, at + index + offset, length)?;
            at += index + offset + length;
            if is_note {
                ranges.push(from..from.checked_add(size)?);
            }
        }
    }
    Some(ranges)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &[u8] = b"52.5200N 13.4050E";

    fn has_secret(data: &[u8]) -> bool {
        data.windows(SECRET.len()).any(|it| it == SECRET)
    }

    fn segment(marker: u8, content: &[u8]) -> Vec<u8> {
        let length = (content.len() as u16 + 2).to_be_bytes();
        [&[0xff, marker][..], &length, content].concat()
    }

    fn exif(turned: u16) -> Vec<u8> {
        [&only_orientation(turned)[..], SECRET].concat()
    }

    #[test]
    fn photos_keep_their_colors_and_direction_only() {
        let icc = [b"ICC_PROFILE\0", &b"colors"[..]].concat();
        let scan = [&segment(0xda, b"head")[..], b"\x01\xff\x00\x02\xff\xd3\x03"].concat();
        let picture = |notes: &[Vec<u8>]| {
            [
                &[0xff, 0xd8][..],
                &notes.concat(),
                &segment(0xe2, &icc),
                &segment(0xc4, b"table"),
                &scan,
                &segment(0xc4, b"another"),
                &scan,
                &[0xff, 0xd9],
            ]
            .concat()
        };
        let exif_with = |tiff: Vec<u8>| segment(0xe1, &[b"Exif\0\0", &tiff[..]].concat());
        let notes = [
            exif_with(exif(6)),
            segment(0xe1, SECRET),
            segment(0xe2, &[b"MPF\0", SECRET].concat()),
            segment(0xed, SECRET),
            segment(0xfe, SECRET),
        ];
        let dirty = [&picture(&notes)[..], SECRET].concat();
        let clean = without_metadata(dirty.clone()).unwrap();
        assert_eq!(clean, picture(&[exif_with(only_orientation(6))]));
        assert_eq!(without_metadata(clean.clone()).unwrap(), clean);
        let upright = without_metadata(picture(&[exif_with(exif(1))]));
        assert_eq!(upright.unwrap(), picture(&[]));
        assert_eq!(without_metadata(dirty[..40].to_vec()), None);
    }

    #[test]
    fn screenshots_lose_their_texts() {
        let chunk = |name: &[u8], content: &[u8]| {
            let length = (content.len() as u32).to_be_bytes();
            [&length, name, content, b"sums"].concat()
        };
        let dirty = [
            PNG.to_vec(),
            chunk(b"IHDR", b"size"),
            chunk(b"iTXt", SECRET),
            chunk(b"eXIf", SECRET),
            chunk(b"IDAT", b"picture"),
            chunk(b"IEND", b""),
            SECRET.to_vec(),
        ];
        let clean = without_metadata(dirty.concat()).unwrap();
        let wanted = [&dirty[0], &dirty[1], &dirty[4], &dirty[5]].map(|it| it.as_slice());
        assert_eq!(clean, wanted.concat());
        assert_eq!(without_metadata(dirty[..3].concat()), None);

        let chunk = |name: &[u8], content: &[u8]| {
            let length = (content.len() as u32).to_le_bytes();
            let end = &[0][..content.len() % 2];
            [name, &length, content, end].concat()
        };
        let webp = |chunks: &[Vec<u8>]| {
            let chunks = chunks.concat();
            let length = (chunks.len() as u32 + 4).to_le_bytes();
            [b"RIFF", &length[..], b"WEBP", &chunks].concat()
        };
        let picture = chunk(b"VP8 ", b"picture");
        let dirty = [
            chunk(b"VP8X", &[0x1c, 0, 0]),
            picture.clone(),
            chunk(b"EXIF", &exif(3)),
            chunk(b"XMP ", SECRET),
        ];
        let clean = [
            chunk(b"VP8X", &[0x18, 0, 0]),
            picture,
            chunk(b"EXIF", &only_orientation(3)),
        ];
        assert_eq!(without_metadata(webp(&dirty)).unwrap(), webp(&clean));
    }

    fn part(name: &[u8], content: &[u8]) -> Vec<u8> {
        let length = (content.len() as u32 + 8).to_be_bytes();
        [&length, name, content].concat()
    }

    fn words(words: &[u32]) -> Vec<u8> {
        words.iter().flat_map(|it| it.to_be_bytes()).collect()
    }

    #[test]
    fn videos_lose_places_without_moving_anything() {
        let start = part(b"ftyp", b"isom");
        let samples = start.len() as u32 + 8;
        let data = part(b"mdat", &[SECRET, b"video", SECRET, SECRET].concat());
        let long = SECRET.len() as u32;
        let track = |kind: &[u8], table: Vec<u8>| {
            let handler = part(b"hdlr", &[&[0; 8], kind, &[0; 13]].concat());
            let table = part(b"minf", &part(b"stbl", &table));
            let media = part(b"mdia", &[handler, table].concat());
            part(b"trak", &[media, part(b"udta", SECRET)].concat())
        };
        // One sample in the first chunk, and two in the second.
        let table = [
            part(b"stsz", &words(&[0, long, 3])),
            part(b"stsc", &words(&[0, 2, 1, 1, 1, 2, 2, 1])),
            part(b"stco", &words(&[0, 2, samples, samples + long + 5])),
        ];
        let movie = part(
            b"moov",
            &[
                part(b"mvhd", b"time"),
                track(b"vide", Vec::new()),
                track(b"meta", table.concat()),
                part(b"udta", SECRET),
                part(b"meta", SECRET),
            ]
            .concat(),
        );
        let dirty = [start, data, movie, part(b"uuid", SECRET)].concat();
        let clean = without_metadata(dirty.clone()).unwrap();
        assert!(!has_secret(&clean));
        assert_eq!(clean.len(), dirty.len());
        for name in [&b"video"[..], b"mvhd", b"vide", b"moov"] {
            let at = |data: &[u8]| data.windows(name.len()).position(|it| it == name);
            assert!(at(&clean).is_some());
            assert_eq!(at(&clean), at(&dirty));
        }
        assert_eq!(without_metadata(dirty[..dirty.len() - 3].to_vec()), None);
    }

    #[test]
    fn pictures_of_phones_lose_their_notes() {
        let info =
            |id: u8, name: &[u8]| part(b"infe", &[&[2, 0, 0, 0, 0, id, 0, 0], name].concat());
        let infos = [vec![0, 0, 0, 0, 0, 2], info(1, b"hvc1"), info(2, b"Exif")].concat();
        let build = |at: u32| {
            let place = |id: u8, from: u32, size: usize| {
                [&[0, id, 0, 0, 0, 1][..], &words(&[from, size as u32])].concat()
            };
            let places = [
                vec![0, 0, 0, 0, 0x44, 0, 0, 2],
                place(1, at, 7),
                place(2, at + 7, SECRET.len()),
            ];
            let parts = [part(b"iinf", &infos), part(b"iloc", &places.concat())].concat();
            let meta = part(b"meta", &[&[0; 4], &parts[..]].concat());
            [part(b"ftyp", b"heic"), meta].concat()
        };
        let start = build(build(0).len() as u32 + 8);
        let picture =
            |notes: &[u8]| [&start[..], &part(b"mdat", &[b"picture", notes].concat())].concat();
        let clean = without_metadata(picture(SECRET)).unwrap();
        assert_eq!(clean, picture(&[0; SECRET.len()]));
    }

    #[test]
    fn raw_photos_lose_where_they_were_taken() {
        let raw = |place: &[u8]| {
            let long = place.len() as u32;
            let mut raw = b"MM\0*".to_vec();
            raw.extend(words(&[8]));
            // The model stays, and the rest is behind the next list.
            raw.extend(b"\0\x03\x01\x10\0\x02\0\0\0\x03cam\0");
            raw.extend(b"\x02\xbc\0\x01");
            raw.extend(words(&[long, 68]));
            raw.extend(b"\x88\x25\0\x04\0\0\0\x01\0\0\0\x32\0\0\0\0");
            raw.extend(b"\0\x01\0\x02\0\x02");
            raw.extend(words(&[long, 68]));
            raw.extend([0; 4]);
            assert_eq!(raw.len(), 68);
            [&raw[..], place, b"picture"].concat()
        };
        let dirty = raw(SECRET);
        let clean = without_metadata(dirty.clone()).unwrap();
        assert!(!has_secret(&clean));
        assert_eq!(clean.len(), dirty.len());
        assert!(clean.starts_with(&dirty[..50]) && clean.ends_with(b"picture"));
        assert_eq!(without_metadata(dirty[..60].to_vec()), None);

        let jxl =
            |notes: &[u8]| [JXL, &part(b"ftyp", b"jxl "), notes, &part(b"jxlc", b"it")].concat();
        let notes = [part(b"Exif", SECRET), part(b"xml ", SECRET)].concat();
        assert_eq!(without_metadata(jxl(&notes)).unwrap(), jxl(b""));
    }

    #[test]
    fn small_files_cannot_ask_for_endless_work() {
        let start = part(b"ftyp", b"heic");
        let infos = part(
            b"iinf",
            &[&[0; 6][..], &part(b"infe", b"\x02\0\0\0\0\x01\0\0Exif")].concat(),
        );
        // One place after another, each with as many pieces as can be.
        let place = |sizes: u8, from: &[u8]| {
            let places = [&[0, 0, 0, 0, sizes, 0, 0xff, 0xff][..], from].concat();
            let parts = [infos.clone(), part(b"iloc", &places)].concat();
            [&start[..], &part(b"meta", &[&[0; 4], &parts[..]].concat())].concat()
        };
        let none = [0, 1, 0, 0, 0xff, 0xff].repeat(0xffff);
        assert_eq!(without_metadata(place(0, &none)), None);
        let pieces = [&[0, 1, 0, 0, 0xff, 0xff][..], &[0xff; 0xffff]].concat();
        assert_eq!(without_metadata(place(0x01, &pieces.repeat(4))), None);
    }

    #[test]
    fn damaged_files_do_no_harm() {
        let mut seed = 1u32;
        let mut next = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 16) as u8
        };
        let starts: [&[u8]; 4] = [
            b"\xff\xd8\xff",
            PNG,
            b"RIFF\0\0\0\0WEBP",
            b"\0\0\0\x0cftypisom\0\0\0\x60moov\0\0\0\x50trak\0\0\0\x40mdia",
        ];
        for start in starts {
            for length in 0..2000 {
                let noise = (0..length % 90).map(|_| match next() % 3 {
                    0 => 0,
                    _ => next() % 40,
                });
                let data = start
                    .iter()
                    .copied()
                    .chain(noise.collect::<Vec<_>>())
                    .collect();
                let _ = without_metadata(data);
            }
        }
        let text = b"just a text".to_vec();
        assert_eq!(without_metadata(text.clone()), Some(text));
    }
}
