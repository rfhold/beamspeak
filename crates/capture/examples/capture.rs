//! Captures a screen, a window or, with `--camera`, a camera for some seconds,
//! and tells what it sees.

use std::thread::sleep;
use std::time::Duration;

fn main() -> Result<(), String> {
    let has = |name| std::env::args().any(|it| it == name);
    let capture = match has("--camera") {
        true => Some(futures_executor::block_on(beamspeak_capture::camera())?),
        false => futures_executor::block_on(beamspeak_capture::screen())?,
    };
    let Some(capture) = capture else {
        println!("nothing chosen");
        return Ok(());
    };
    for _ in 0..5 {
        sleep(Duration::from_secs(1));
        match capture.picture() {
            Some(it) => {
                let middle = it.height / 2 * it.width + it.width / 2;
                let color = it.height / 4 * (it.width / 2) + it.width / 4;
                let (y, u, v) = (it.y[middle], it.u[color], it.v[color]);
                println!("{:?} {}x{} {y} {u} {v}", capture.kind, it.width, it.height);
            }
            None => println!("{:?} without a picture", capture.kind),
        }
    }
    drop(capture);
    // So that the system hears of the end.
    sleep(Duration::from_millis(500));
    Ok(())
}
