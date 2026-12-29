//! Pictures in packets. Only what says how they belong together is readable.

use std::collections::BTreeMap;

use bytes::{BufMut, Bytes, BytesMut};
use rtc::rtp::Packet;
use rtc::rtp::codec::vp9::Vp9Packet;
use rtc::rtp::packetizer::Depacketizer;

/// Leaves room for whatever else a packet through a tunnel needs.
const MAX_BYTES: usize = 1100;
/// Packets waiting for one that is missing.
const MAX_WAITING: usize = 2048;

const HAS_NUMBER: u8 = 0x80;
const DEPENDS: u8 = 0x40;
const STARTS: u8 = 0x08;
const ENDS: u8 = 0x04;

/// The contents of the packets for a picture. `number` counts pictures.
pub fn split(picture: &[u8], number: u16, is_key: bool) -> impl Iterator<Item = Bytes> {
    let last = picture.len().div_ceil(MAX_BYTES) - 1;
    let pieces = picture.chunks(MAX_BYTES).enumerate();
    pieces.map(move |(index, piece)| {
        let mut flags = HAS_NUMBER;
        flags |= if is_key { 0 } else { DEPENDS };
        flags |= if index == 0 { STARTS } else { 0 };
        flags |= if index == last { ENDS } else { 0 };
        let mut data = BytesMut::with_capacity(piece.len() + 3);
        data.put_u8(flags);
        data.put_u16(number | 0x8000);
        data.put_slice(piece);
        data.freeze()
    })
}

struct Piece {
    video: u32,
    starts: bool,
    ends: bool,
    depends: bool,
    data: Bytes,
}

/// A whole picture as it came, still encrypted.
pub struct Whole {
    /// The number of the share, by which the relay calls it.
    pub video: u32,
    /// Whether it can be shown without the ones before.
    pub is_key: bool,
    pub data: Vec<u8>,
}

/// Puts the packets of one track together again, in order.
#[derive(Default)]
pub struct Joiner {
    waiting: BTreeMap<u64, Piece>,
    newest: Option<u64>,
    /// The number of the first packet that has not been used.
    next: Option<u64>,
    header: Vp9Packet,
}

impl Joiner {
    pub fn add(&mut self, packet: &Packet) {
        let sequence = packet.header.sequence_number;
        let number = match self.newest {
            Some(newest) => {
                let ahead = i64::from(sequence.wrapping_sub(newest as u16) as i16);
                newest.saturating_add_signed(ahead)
            }
            // Leaves room below for some that come late.
            None => (1 << 16) + u64::from(sequence),
        };
        self.newest = self.newest.max(Some(number));
        if self.next.is_some_and(|next| number < next) {
            return;
        }
        // An empty packet only measures the connection.
        let data = self.header.depacketize(&packet.payload);
        let is_empty = packet.payload.is_empty();
        let Ok(data) = data.or(if is_empty { Ok(Bytes::new()) } else { Err(()) }) else {
            return;
        };
        let piece = Piece {
            video: packet.header.csrc.first().copied().unwrap_or_default(),
            starts: !is_empty && self.header.b,
            ends: !is_empty && (self.header.e || packet.header.marker),
            depends: self.header.p,
            data,
        };
        if self.waiting.len() == MAX_WAITING {
            self.waiting.clear();
            self.next = None;
        }
        self.waiting.insert(number, piece);
    }

    /// The next picture, or a later one that does not need those before.
    pub fn take(&mut self) -> Option<Whole> {
        while let Some(next) = self.next
            && let Some(piece) = self.waiting.get(&next)
            && piece.data.is_empty()
        {
            self.waiting.remove(&next);
            self.next = Some(next + 1);
        }
        let next = self.next.and_then(|at| Some((at, self.end_of(at)?)));
        let (start, end) = next.or_else(|| {
            let mut starts = self
                .waiting
                .iter()
                .filter(|(_, it)| it.starts && !it.depends);
            starts.find_map(|(at, _)| Some((*at, self.end_of(*at)?)))
        })?;
        let first = &self.waiting[&start];
        let mut whole = Whole {
            video: first.video,
            is_key: !first.depends,
            data: Vec::new(),
        };
        for (_, piece) in self.waiting.range(start..=end) {
            whole.data.extend_from_slice(&piece.data);
        }
        self.waiting = self.waiting.split_off(&(end + 1));
        self.next = Some(end + 1);
        Some(whole)
    }

    /// Whether packets wait for one that is missing.
    pub fn is_waiting(&self) -> bool {
        !self.waiting.is_empty()
    }

    fn end_of(&self, start: u64) -> Option<u64> {
        if !self.waiting.get(&start)?.starts {
            return None;
        }
        let pieces = (start..).map_while(|at| Some((at, self.waiting.get(&at)?)));
        let mut pieces = pieces.take_while(|(at, it)| *at == start || !it.starts);
        pieces.find(|(_, it)| it.ends).map(|(at, _)| at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Packets for pictures of these sizes. The first is a key frame.
    fn packets(from: u16, sizes: &[usize]) -> Vec<Packet> {
        let mut packets = Vec::new();
        for (index, size) in sizes.iter().enumerate() {
            let picture = vec![index as u8; *size];
            let pieces: Vec<_> = split(&picture, index as u16, index == 0).collect();
            let count = pieces.len();
            for (at, payload) in pieces.into_iter().enumerate() {
                let mut packet = Packet::default();
                packet.header.sequence_number = from.wrapping_add(packets.len() as u16);
                packet.header.marker = at + 1 == count;
                packet.header.csrc = vec![7];
                packet.payload = payload;
                packets.push(packet);
            }
        }
        packets
    }

    fn join(joiner: &mut Joiner, packets: &[Packet]) -> Vec<(u8, usize, bool)> {
        let mut out = Vec::new();
        for packet in packets {
            joiner.add(packet);
            while let Some(whole) = joiner.take() {
                assert_eq!(whole.video, 7);
                out.push((whole.data[0], whole.data.len(), whole.is_key));
            }
        }
        out
    }

    const SIZES: [usize; 3] = [5000, 100, 2200];
    const WHOLE: [(u8, usize, bool); 3] = [(0, 5000, true), (1, 100, false), (2, 2200, false)];

    #[test]
    fn pictures_come_back_in_any_order() {
        // Also where the numbers start again.
        for from in [0, 65_533] {
            let mut packets = packets(from, &SIZES);
            assert_eq!(join(&mut Joiner::default(), &packets), WHOLE);
            packets.reverse();
            assert_eq!(join(&mut Joiner::default(), &packets), WHOLE);
        }
    }

    #[test]
    fn a_gap_waits_for_the_packet_or_a_key_frame() {
        let mut first = packets(10, &SIZES);
        let missing = first.remove(5);
        let mut joiner = Joiner::default();
        assert_eq!(join(&mut joiner, &first), WHOLE[..1]);
        assert!(joiner.is_waiting());
        assert_eq!(join(&mut joiner, &[missing]), WHOLE[1..]);
        assert!(!joiner.is_waiting());

        let mut joiner = Joiner::default();
        assert_eq!(join(&mut joiner, &first), WHOLE[..1]);
        assert_eq!(join(&mut joiner, &packets(18, &SIZES)), WHOLE);
        assert_eq!(join(&mut joiner, &first), []);
    }

    #[test]
    fn empty_packets_are_nothing() {
        let mut packets = packets(0, &[100]);
        let mut empty = Packet::default();
        empty.header.sequence_number = 1;
        packets.push(empty.clone());
        let mut next = split(&[1; 50], 1, false);
        empty.payload = next.next().unwrap();
        empty.header.sequence_number = 2;
        empty.header.csrc = vec![7];
        packets.push(empty);
        let whole = [(0, 100, true), (1, 50, false)];
        assert_eq!(join(&mut Joiner::default(), &packets), whole);
    }
}
