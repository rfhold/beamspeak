//! Encrypts files in pieces, each on its own, so that they can go on after a
//! break and need not be in memory twice.

use beamspeak_protocol::{FILE_PIECE_BYTES, FILE_TAG_BYTES};
use chacha20poly1305::aead::Aead;
use chacha20poly1305::{ChaCha20Poly1305, KeyInit};

/// Of the file itself in one piece.
const ROOM: usize = FILE_PIECE_BYTES - FILE_TAG_BYTES;

pub(crate) type Key = [u8; 32];

/// How many there are. Empty files have one too.
pub(crate) fn count(size: u64) -> u64 {
    size.div_ceil(ROOM as u64).max(1)
}

/// Every key is for one file that never changes, so counting is enough. The
/// last piece is marked, or someone could cut off the end.
fn nonce(index: u64, size: u64) -> [u8; 12] {
    let mut nonce = [0; 12];
    nonce[3..11].copy_from_slice(&index.to_be_bytes());
    nonce[11] = (index + 1 == count(size)).into();
    nonce
}

fn range(index: u64, size: u64) -> Option<std::ops::Range<usize>> {
    if index >= count(size) {
        return None;
    }
    let from = usize::try_from(index).ok()?.checked_mul(ROOM)?;
    let size = usize::try_from(size).ok()?;
    Some(from..size.min(from + ROOM))
}

/// Always gives the same for the same piece.
pub(crate) fn seal(key: &Key, data: &[u8], index: u64) -> Option<Vec<u8>> {
    let size = data.len() as u64;
    let cipher = ChaCha20Poly1305::new(key.into());
    let plain = &data[range(index, size)?];
    cipher.encrypt(&nonce(index, size).into(), plain).ok()
}

/// `size` is that of the whole file, from the message.
pub(crate) fn open(key: &Key, size: u64, index: u64, sealed: &[u8]) -> Option<Vec<u8>> {
    if sealed.len() != range(index, size)?.len() + FILE_TAG_BYTES {
        return None;
    }
    let cipher = ChaCha20Poly1305::new(key.into());
    cipher.decrypt(&nonce(index, size).into(), sealed).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use beamspeak_protocol::sealed_file_bytes;

    #[test]
    fn pieces_are_only_good_in_their_own_place() {
        let key = [7; 32];
        for size in [0, 1, ROOM, ROOM + 1, 3 * ROOM] {
            let data: Vec<u8> = (0..size).map(|it| (it % 251) as u8).collect();
            let size = size as u64;
            let sealed: Vec<_> = (0..count(size))
                .map(|index| seal(&key, &data, index).unwrap())
                .collect();
            assert_eq!(seal(&key, &data, count(size)), None);
            assert!(
                sealed
                    .iter()
                    .rev()
                    .skip(1)
                    .all(|it| it.len() == FILE_PIECE_BYTES)
            );
            let total: usize = sealed.iter().map(Vec::len).sum();
            assert_eq!(total as u64, sealed_file_bytes(size));
            let opened = (0..)
                .zip(&sealed)
                .map(|(at, it)| open(&key, size, at, it).unwrap());
            assert_eq!(opened.collect::<Vec<_>>().concat(), data);
        }

        let data = vec![1; 2 * ROOM];
        let size = data.len() as u64;
        let first = seal(&key, &data, 0).unwrap();
        assert_eq!(open(&key, size, 1, &first), None, "out of order");
        assert_eq!(open(&key, ROOM as u64, 0, &first), None, "cut off");
        assert_eq!(open(&[8; 32], size, 0, &first), None);
        let mut changed = first;
        changed[5] ^= 1;
        assert_eq!(open(&key, size, 0, &changed), None);
    }
}
