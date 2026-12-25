//! Makes sure that only one of several processes does the work.

use std::future::pending;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Result, bail};
use tokio::signal::unix::{SignalKind, signal};
use tokio::time::{Instant, sleep, timeout, timeout_at};

use crate::{ABSENT, Store};

/// How long others wait for someone who is gone. NATS itself needs about six
/// seconds to go on after losing a server, which must not cost the lease.
const LIFETIME: Duration = Duration::from_secs(18);
/// The holder gives up this much earlier than others can take over.
const MARGIN: Duration = Duration::from_secs(3);
const RENEWAL: Duration = Duration::from_secs(2);
const RETRY: Duration = Duration::from_millis(500);

/// Its key in every store.
pub const LEASE: &str = "lease";

/// The right to work, for as long as it is kept.
pub struct Lease {
    store: Store,
    key: String,
    holder: String,
    revision: u64,
    /// When it was last asked for, which is before NATS started counting.
    renewed: Instant,
}

impl Lease {
    /// Waits until nobody else has it. `holder` is for people to read.
    pub async fn acquire(store: Store, key: &str, holder: &str) -> Self {
        loop {
            let renewed = Instant::now();
            let created = store.put(key, holder.as_bytes(), ABSENT, Some(LIFETIME));
            match created.await {
                // Too late if the answer took so long.
                Ok(Some(revision)) if renewed.elapsed() < LIFETIME - MARGIN => {
                    return Self {
                        store,
                        key: key.into(),
                        holder: holder.into(),
                        revision,
                        renewed,
                    };
                }
                Ok(_) => {}
                Err(err) => eprintln!("cannot ask for the lease: {err:#}"),
            }
            sleep(RETRY).await;
        }
    }

    /// Returns once it is lost. The caller must stop working at once.
    pub async fn keep(&mut self) {
        loop {
            sleep(RENEWAL).await;
            let end = self.renewed + LIFETIME - MARGIN;
            let renewed = Instant::now();
            match timeout_at(end, self.renew()).await {
                Ok(Ok(Some(revision))) => {
                    self.revision = revision;
                    self.renewed = renewed;
                }
                // Someone else has it, or time is up.
                Ok(Ok(None)) | Err(_) => return,
                Ok(Err(err)) => eprintln!("cannot renew the lease: {err:#}"),
            }
        }
    }

    async fn renew(&self) -> Result<Option<u64>> {
        let holder = self.holder.as_bytes();
        let renewal = self
            .store
            .put(&self.key, holder, self.revision, Some(LIFETIME));
        match renewal.await {
            // An earlier renewal may have worked although its answer was lost.
            Ok(None) => {
                let current = self.store.get(&self.key).await?;
                let ours = current.filter(|it| it.value == holder);
                Ok(ours.map(|it| it.revision))
            }
            result => result,
        }
    }

    /// Lets the next one start without waiting.
    pub async fn release(self) {
        // The last renewal may have worked without this side hearing of it.
        if let Ok(Some(current)) = self.store.get(&self.key).await
            && current.value == self.holder.as_bytes()
        {
            let _ = self.store.delete(&self.key, current.revision).await;
        }
    }
}

/// This process's turn to work with a store. Others that share it stand by.
pub struct Turn(Option<Lease>);

impl Turn {
    /// Waits for it. There is nothing to wait for if the store is not shared.
    pub async fn wait(store: Option<&Store>) -> Self {
        let Some(store) = store.filter(|store| store.is_shared()) else {
            return Self(None);
        };
        let host = std::fs::read_to_string("/etc/hostname").unwrap_or_default();
        let since = SystemTime::now().duration_since(UNIX_EPOCH);
        let since = since.unwrap_or_default().as_nanos();
        let holder = format!("{} {} {since}", host.trim(), std::process::id());
        let mut lease = std::pin::pin!(Lease::acquire(store.clone(), LEASE, &holder));
        let lease = match timeout(Duration::from_secs(1), &mut lease).await {
            Ok(lease) => lease,
            Err(_) => {
                println!("standing by, as another process is active");
                lease.await
            }
        };
        println!("active");
        Self(Some(lease))
    }

    /// Returns once the work must end: without an error if someone asked this
    /// process to stop.
    pub async fn over(&mut self) -> Result<()> {
        let mut terminate = signal(SignalKind::terminate())?;
        let lost = async {
            match &mut self.0 {
                Some(lease) => lease.keep().await,
                None => pending().await,
            }
        };
        tokio::select! {
            () = lost => bail!("lost the store to another process"),
            _ = terminate.recv() => Ok(()),
            result = tokio::signal::ctrl_c() => Ok(result?),
        }
    }

    /// Lets the next one start. Call this after the work has ended.
    pub async fn end(self) {
        if let Some(lease) = self.0 {
            lease.release().await;
        }
    }
}
