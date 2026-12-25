//! Writes numbered values for a while, then checks that every one that was
//! confirmed is there. For `scripts/test-failover.sh`.

use std::time::{Duration, Instant};

use anyhow::{Result, ensure};
use beamspeak_store::{ABSENT, Store};

#[tokio::main]
async fn main() -> Result<()> {
    let servers = std::env::args().nth(1).unwrap_or_default();
    let store = Store::nats(&servers, "hammer", 3).await?;
    println!("ready");
    let (start, mut last) = (Instant::now(), Instant::now());
    let (mut confirmed, mut failed, mut longest) = (Vec::new(), 0, Duration::ZERO);
    for n in 0.. {
        if start.elapsed() > Duration::from_secs(25) {
            break;
        }
        let key = format!("log.{n:08}");
        match store.put(&key, key.as_bytes(), ABSENT, None).await {
            Ok(Some(_)) => {
                longest = longest.max(last.elapsed());
                last = Instant::now();
                confirmed.push(key);
            }
            Ok(None) => anyhow::bail!("{key} was there already"),
            Err(_) => failed += 1,
        }
    }
    for key in &confirmed {
        let entry = store.get(key).await?;
        ensure!(
            entry.is_some_and(|it| it.value == key.as_bytes()),
            "{key} is lost"
        );
    }
    let count = confirmed.len();
    println!("{count} confirmed and all there, {failed} failed, longest pause {longest:?}");
    Ok(())
}
