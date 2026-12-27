use std::collections::HashSet;

use anyhow::{Context, Result, ensure};
use futures_util::{StreamExt, TryStreamExt, stream};

use crate::lease::LEASE;
use crate::{Entry, PARALLEL, Store};

/// How much to hold in memory and to save at once.
const BATCH: usize = 500;

/// Restoring a snapshot must never reissue one-use device keys.
pub const PREKEY_GENERATION: &str = "prekey_generation";

fn portable(key: &str) -> bool {
    !matches!(key, LEASE | PREKEY_GENERATION)
}

/// Copies everything to a store that is empty, or has only some of the same
/// because an earlier try was interrupted. Returns how many values that was.
/// The first store can be in use: each value is copied as it is at some moment
/// meanwhile.
pub async fn copy(from: &Store, to: &Store) -> Result<usize> {
    let keys = from.keys("").await?;
    let mut done = HashSet::new();
    for key in to.keys("").await? {
        if let Some(there) = to.get(&key).await? {
            let entry = from.get(&key).await?.filter(|_| portable(&key));
            let same = entry.is_some_and(|entry| entry.value == there.value);
            ensure!(same, "there is something else already");
            done.insert(key);
        }
    }
    let mut count = 0;
    for keys in keys.chunks(BATCH) {
        let found = stream::iter(keys).map(async |key| {
            let entry = from.get(key).await?;
            anyhow::Ok(entry.map(|entry| (key.clone(), entry)))
        });
        let found: Vec<Option<(String, Entry)>> = found.buffered(PARALLEL).try_collect().await?;
        // Whoever is active there is not so here.
        let found = found.into_iter().flatten().filter(|(key, _)| portable(key));
        let found: Vec<_> = found.collect();
        let missing = found.iter().filter(|(key, _)| !done.contains(key));
        let missing: Vec<_> = missing.cloned().collect();
        to.add(&missing).await?;
        for (key, entry) in &missing {
            let copy = to.get(key).await?;
            let is_over = entry.lifetime.is_some() && copy.is_none();
            let same = copy.is_some_and(|copy| copy.value == entry.value);
            ensure!(same || is_over, "{key} was not copied correctly");
        }
        count += found.len();
    }
    // Otherwise a mistyped name would look like a good backup.
    (count > 0)
        .then_some(count)
        .context("there is nothing to copy")
}
