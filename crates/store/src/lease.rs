//! Makes sure that only one of several processes does the work.

use std::time::Duration;

use anyhow::Result;
use tokio::time::{Instant, sleep, timeout_at};

use crate::{ABSENT, Store};

/// How long others wait for someone who is gone. NATS itself needs about six
/// seconds to go on after losing a server, which must not cost the lease.
const LIFETIME: Duration = Duration::from_secs(18);
/// The holder gives up this much earlier than others can take over.
const MARGIN: Duration = Duration::from_secs(3);
const RENEWAL: Duration = Duration::from_secs(2);
const RETRY: Duration = Duration::from_millis(500);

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
        let _ = self.store.delete(&self.key, self.revision).await;
    }
}
