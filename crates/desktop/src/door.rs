//! Lets the next start of the program find one that runs without a window.

use std::fs;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Result, anyhow};
use beamspeak_core::hex;

const PATIENCE: Duration = Duration::from_secs(2);
const YES: &[u8] = b"yes";
/// In hex digits.
const SECRET: usize = 64;

/// Open for as long as this exists.
pub struct Door {
    file: PathBuf,
    address: SocketAddr,
    is_closed: Arc<AtomicBool>,
}

impl Door {
    /// Calls `knocked` whenever [`knock`] finds this. The file says how, and
    /// only the user can read it.
    pub fn open(file: PathBuf, knocked: impl Fn() + Send + 'static) -> Result<Self> {
        let mut secret = [0; SECRET / 2];
        getrandom::fill(&mut secret).map_err(|err| anyhow!("no randomness: {err}"))?;
        let secret = hex(&secret);
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let address = listener.local_addr()?;
        let _ = fs::remove_file(&file);
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        write!(options.open(&file)?, "{address} {secret}")?;
        let is_closed = Arc::new(AtomicBool::new(false));
        let closed = Arc::clone(&is_closed);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                if closed.load(Ordering::Relaxed) {
                    return;
                }
                if stream.is_ok_and(|it| is_friend(it, &secret)) {
                    knocked();
                }
            }
        });
        Ok(Self {
            file,
            address,
            is_closed,
        })
    }
}

impl Drop for Door {
    fn drop(&mut self) {
        self.is_closed.store(true, Ordering::Relaxed);
        let _ = fs::remove_file(&self.file);
        // Or the thread would wait for ever.
        let _ = TcpStream::connect_timeout(&self.address, PATIENCE);
    }
}

fn is_friend(mut stream: TcpStream, secret: &str) -> bool {
    let mut said = [0; SECRET];
    stream.set_read_timeout(Some(PATIENCE)).is_ok()
        && stream.read_exact(&mut said).is_ok()
        && said == secret.as_bytes()
        && stream.write_all(YES).is_ok()
}

/// Asks a program that runs without a window to show it. Returns whether there
/// is one.
pub fn knock(file: &Path) -> bool {
    let ask = || {
        let text = fs::read_to_string(file).ok()?;
        let (address, secret) = text.split_once(' ')?;
        let address: SocketAddr = address.parse().ok()?;
        let mut stream = TcpStream::connect_timeout(&address, PATIENCE).ok()?;
        stream.set_read_timeout(Some(PATIENCE)).ok()?;
        stream.write_all(secret.as_bytes()).ok()?;
        let mut answer = [0; YES.len()];
        stream.read_exact(&mut answer).ok()?;
        Some(answer == *YES)
    };
    ask().unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    #[test]
    fn only_who_knows_the_secret_is_let_in() {
        let file = std::env::temp_dir().join(format!("beamspeak-door-{}", std::process::id()));
        assert!(!knock(&file));
        let (sender, knocks) = channel();
        let door = Door::open(file.clone(), move || sender.send(()).unwrap()).unwrap();
        assert!(knock(&file));
        knocks.recv_timeout(PATIENCE).unwrap();

        let known = fs::read_to_string(&file).unwrap();
        let wrong = format!("{} {}", door.address, "0".repeat(SECRET));
        fs::write(&file, wrong).unwrap();
        assert!(!knock(&file));
        assert!(knocks.try_recv().is_err());

        drop(door);
        assert!(!file.exists());
        fs::write(&file, known).unwrap();
        assert!(!knock(&file), "left from a program that is gone");
        fs::remove_file(&file).unwrap();
    }
}
