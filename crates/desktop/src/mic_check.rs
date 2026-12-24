use std::thread::sleep;
use std::time::{Duration, Instant};

use anyhow::{Result, ensure};
use beamspeak_native::{Audio, SystemAudio};
use beamspeak_voice::vad::level_db;

/// Prints the loudest level of every half second for five seconds.
pub fn run(gate_db: f32) -> Result<()> {
    let mut microphone = SystemAudio.microphone()?;
    println!("listening for 5 s; the voice gate opens at {gate_db:.0} dB");
    let mut loudest = f32::NEG_INFINITY;
    for _ in 0..10 {
        let start = Instant::now();
        let mut peak = f32::NEG_INFINITY;
        while start.elapsed() < Duration::from_millis(500) {
            while let Some(frame) = microphone.read()? {
                peak = peak.max(level_db(&frame));
            }
            sleep(Duration::from_millis(5));
        }
        let gate = if peak >= gate_db { "open" } else { "closed" };
        println!("{peak:6.1} dB  gate {gate}");
        loudest = loudest.max(peak);
    }
    ensure!(loudest.is_finite(), "the microphone delivers only silence");
    Ok(())
}
