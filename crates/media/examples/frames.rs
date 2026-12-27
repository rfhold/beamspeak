use std::time::Instant;

use beamspeak_media::Frames;

fn main() {
    let mut frames = Frames::new();
    frames.set_sender(42, &[7; 32]);
    frames.set_receiver(42, &[7; 32]);
    let opus = [1; 100];
    let mut times = Vec::with_capacity(100_000);
    for _ in 0..100_000 {
        let start = Instant::now();
        let encrypted = frames.encrypt(&opus).unwrap();
        let decoded = frames.decrypt(42, &encrypted).unwrap();
        times.push(start.elapsed());
        assert_eq!(decoded, opus);
    }
    times.sort_unstable();
    println!(
        "100-byte SFrame encrypt + decrypt: median {:?}, p99 {:?}",
        times[50_000], times[99_000]
    );
}
