//! How long a second of video takes to encode and decode.

use std::time::{Duration, Instant};

use beamspeak_video::{Content, Decoder, Encoder, Order, Picture};

fn main() -> anyhow::Result<()> {
    for (width, height, kbps, content) in [
        (1920, 1080, 2500, Content::Screen),
        (1280, 720, 1200, Content::Camera),
        (640, 360, 300, Content::Screen),
    ] {
        let mut encoder = Encoder::new(width, height, kbps, content)?;
        let mut decoder = Decoder::new()?;
        let (mut picture, mut seen, mut shown) = (Picture::default(), Picture::default(), vec![]);
        let mut pixels = vec![0u8; width * height * 4];
        let [mut convert, mut encode, mut decode, mut write] = [Duration::ZERO; 4];
        let (mut bytes, mut slowest) = (0, Duration::ZERO);
        const FRAMES: usize = 150;
        for i in 0..FRAMES {
            // Like text that scrolls.
            for (at, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let (x, y) = (at % width, at / width + i * 3);
                let is_ink = y % 20 < 13 && (x * 7 + y / 20 * 31) % 11 < 4 && x % 9 < 6;
                pixel.copy_from_slice(&[if is_ink { 20 } else { 240 }; 4]);
            }
            let mut last = Instant::now();
            let mut lap = |total: &mut Duration| {
                let took = last.elapsed();
                *total += took;
                last = Instant::now();
                took
            };
            picture.fill(&pixels, width * 4, width, height, Order::Bgra);
            lap(&mut convert);
            let Some(encoded) = encoder.encode(&picture, i as i64 * 3000, false)? else {
                continue;
            };
            slowest = slowest.max(lap(&mut encode));
            bytes += encoded.data.len();
            decoder.decode(encoded.data, &mut seen)?;
            lap(&mut decode);
            seen.write(&mut shown, Order::Bgra);
            lap(&mut write);
        }
        let each = |it: Duration| it.as_secs_f64() * 1000.0 / FRAMES as f64;
        println!(
            "{width}x{height} {content:?}: convert {:.1} ms, encode {:.1} ms (most {:.0}), decode {:.1} ms, back {:.1} ms, {} kbit/s",
            each(convert),
            each(encode),
            slowest.as_secs_f64() * 1000.0,
            each(decode),
            each(write),
            bytes * 8 * 30 / FRAMES / 1000
        );
    }
    Ok(())
}
