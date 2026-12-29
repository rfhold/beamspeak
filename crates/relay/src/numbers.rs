//! Makes one stream out of the packets of several, one after the other.

use std::time::Instant;

pub(crate) struct Numbers {
    /// How fast timestamps count.
    clock_khz: u32,
    /// What to add to the source's numbers.
    sequence_offset: u64,
    time_offset: u32,
    /// The first number given to the source.
    first: u64,
    /// The last packet sent.
    sequence: u64,
    time: u32,
    sent: Instant,
}

impl Numbers {
    pub fn new(clock_khz: u32) -> Self {
        Self {
            clock_khz,
            sequence_offset: 0,
            time_offset: 0,
            first: 1,
            sequence: 0,
            time: 0,
            sent: Instant::now(),
        }
    }

    /// Goes on with another source, whose first packet this is.
    pub fn begin(&mut self, theirs: u64, time: u32, now: Instant) {
        let silence = now.saturating_duration_since(self.sent).as_millis() as u32;
        self.first = self.sequence + 1;
        self.sequence_offset = self.first.wrapping_sub(theirs);
        self.time_offset = self
            .time
            .wrapping_add(silence.max(20).wrapping_mul(self.clock_khz))
            .wrapping_sub(time);
    }

    /// The numbers under which to send a packet of the source.
    ///
    /// No number is ever used for two packets: encryption depends on that.
    pub fn next(&mut self, theirs: u64, time: u32, now: Instant) -> Option<(u64, u32)> {
        let sequence = theirs.wrapping_add(self.sequence_offset);
        let time = time.wrapping_add(self.time_offset);
        // Sent before the source got its turn, but late. Its number is taken.
        // As they wrap around, such numbers may also be huge.
        if sequence < self.first || sequence > u64::MAX / 2 {
            return None;
        }
        if sequence > self.sequence {
            (self.sequence, self.time, self.sent) = (sequence, time, now);
        }
        Some((sequence, time))
    }
}
