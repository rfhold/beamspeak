//! Turns packets that arrive early, late, reordered or never into a steady
//! stream. The caller pulls one packet per packet duration.

use std::collections::BTreeMap;
use std::time::Duration;

use crate::{FRAME, SAMPLE_RATE};

/// Packets buffered before playing. Grows with measured jitter.
const MIN_DEPTH: usize = 2;
const MAX_DEPTH: usize = 10;
/// Packets beyond the target depth before one is skipped to catch up.
const SLACK: usize = 3;
/// A longer run of missing packets is a jump, not loss.
const MAX_GAP: u64 = 10;
const CAPACITY: usize = 50;
/// A larger delay is a pause in speech, not jitter.
const MAX_JITTER_MS: f64 = 200.0;

#[derive(Debug, PartialEq, Eq)]
pub enum Playout {
    Packet(Vec<u8>),
    /// The packet is missing. The one after it, if here, helps conceal that.
    Lost {
        next: Option<Vec<u8>>,
    },
    /// Nothing to play: the sender paused, or the buffer is refilling.
    Idle,
}

#[derive(Debug, Default)]
pub struct JitterBuffer {
    /// Keyed by sequence number, extended so that it never wraps.
    packets: BTreeMap<u64, Vec<u8>>,
    highest: Option<u64>,
    /// The packet due next, unless refilling.
    next: Option<u64>,
    played_up_to: u64,
    pulls_while_filling: usize,
    transit_ms: Option<f64>,
    jitter_ms: f64,
}

impl JitterBuffer {
    pub fn push(&mut self, sequence: u16, timestamp: u32, arrival: Duration, payload: Vec<u8>) {
        self.measure_jitter(timestamp, arrival);
        let sequence = self.extend(sequence);
        self.highest = self.highest.max(Some(sequence));
        if sequence >= self.played_up_to {
            self.packets.insert(sequence, payload);
        }
        if self.packets.len() > CAPACITY {
            self.packets.pop_first();
        }
    }

    pub fn pull(&mut self) -> Playout {
        let depth = self.target_depth();
        if self.packets.len() > depth + SLACK {
            self.packets.pop_first();
            self.next = self.next.and(self.first());
        }
        let Some(first) = self.first() else {
            self.next = None;
            return Playout::Idle;
        };
        if self.next.is_none() {
            // The second condition releases bursts shorter than the depth.
            if self.packets.len() < depth && self.pulls_while_filling < depth {
                self.pulls_while_filling += 1;
                return Playout::Idle;
            }
            self.pulls_while_filling = 0;
        }

        let due = match self.next {
            Some(next) if first - next <= MAX_GAP => next,
            _ => first,
        };
        self.next = Some(due + 1);
        self.played_up_to = due + 1;
        match self.packets.remove(&due) {
            Some(packet) => Playout::Packet(packet),
            None => Playout::Lost {
                next: self.packets.get(&(due + 1)).cloned(),
            },
        }
    }

    fn first(&self) -> Option<u64> {
        self.packets
            .first_key_value()
            .map(|(&sequence, _)| sequence)
    }

    /// Enough to ride out twice the measured jitter.
    fn target_depth(&self) -> usize {
        let packets = 2.0 * self.jitter_ms / FRAME.as_millis() as f64;
        (packets.ceil() as usize + 1).clamp(MIN_DEPTH, MAX_DEPTH)
    }

    /// Smoothed variation in transit time, as in RFC 3550 section 6.4.1.
    fn measure_jitter(&mut self, timestamp: u32, arrival: Duration) {
        let sent_ms = f64::from(timestamp) * 1000.0 / f64::from(SAMPLE_RATE);
        let transit = arrival.as_secs_f64() * 1000.0 - sent_ms;
        if let Some(previous) = self.transit_ms.replace(transit) {
            let change = (transit - previous).abs();
            if change < MAX_JITTER_MS {
                self.jitter_ms += (change - self.jitter_ms) / 16.0;
            }
        }
    }

    /// The extended number nearest the highest one seen.
    fn extend(&self, sequence: u16) -> u64 {
        // Starting high leaves room for packets older than the first.
        let highest = self.highest.unwrap_or(u64::from(sequence) + (1 << 16));
        let delta = sequence.wrapping_sub(highest as u16) as i16;
        highest.saturating_add_signed(delta.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A buffer that received the given sequence numbers on schedule.
    fn received(sequences: &[u16]) -> JitterBuffer {
        let mut buffer = JitterBuffer::default();
        push(&mut buffer, sequences);
        buffer
    }

    fn push(buffer: &mut JitterBuffer, sequences: &[u16]) {
        for &n in sequences {
            buffer.push(n, u32::from(n) * 960, FRAME * n.into(), vec![n as u8]);
        }
    }

    fn packet(n: u8) -> Playout {
        Playout::Packet(vec![n])
    }

    #[test]
    fn restores_order() {
        let mut buffer = received(&[1, 0, 2]);
        assert_eq!(
            [(); 4].map(|()| buffer.pull()),
            [packet(0), packet(1), packet(2), Playout::Idle]
        );
    }

    #[test]
    fn plays_across_sequence_wraparound() {
        let mut buffer = received(&[65534, 65535, 0, 1]);
        let played = [(); 4].map(|()| buffer.pull());
        assert_eq!(played, [packet(254), packet(255), packet(0), packet(1)]);
    }

    #[test]
    fn reports_loss_and_discards_the_packet_if_it_shows_up_late() {
        let mut buffer = received(&[0, 2]);
        assert_eq!(buffer.pull(), packet(0));
        let next = Some(vec![2]);
        assert_eq!(buffer.pull(), Playout::Lost { next });
        push(&mut buffer, &[1]);
        assert_eq!(buffer.pull(), packet(2));
        assert_eq!(buffer.pull(), Playout::Idle);
    }

    #[test]
    fn waits_to_fill_but_not_forever() {
        let mut buffer = received(&[0]);
        assert_eq!(buffer.pull(), Playout::Idle);
        assert!((0..MIN_DEPTH).any(|_| buffer.pull() == packet(0)));
    }

    #[test]
    fn skips_large_gaps() {
        let mut buffer = received(&[0, 1, 200, 201]);
        let played = [(); 4].map(|()| buffer.pull());
        assert_eq!(played, [packet(0), packet(1), packet(200), packet(201)]);
    }

    #[test]
    fn catches_up_when_too_full() {
        let mut buffer = received(&Vec::from_iter(0..20));
        for _ in 0..10 {
            buffer.pull();
        }
        assert!(buffer.packets.len() <= MIN_DEPTH + SLACK);
    }

    #[test]
    fn depth_follows_jitter_but_ignores_pauses() {
        let depth_with = |delay_ms: fn(u64) -> u64| {
            let mut buffer = JitterBuffer::default();
            for n in 0..100 {
                let arrival = Duration::from_millis(n * 20 + delay_ms(n));
                buffer.push(n as u16, n as u32 * 960, arrival, vec![]);
            }
            buffer.target_depth()
        };
        assert_eq!(depth_with(|_| 0), MIN_DEPTH);
        assert_eq!(depth_with(|n| n / 10 * 5000), MIN_DEPTH);
        assert!(depth_with(|n| n % 2 * 40) >= 4);
    }
}
