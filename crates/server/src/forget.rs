//! Erases what a server has of people who deleted their account.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result};
use beamspeak_store::ABSENT;
use serde_json::Value;
use tokio::sync::oneshot;
use tokio::time::interval;

use crate::connection::now_ms;
use crate::people::{INBOX, parse_user};
use crate::{Shared, hex};

/// How often to ask the account service who that is.
const INTERVAL: Duration = Duration::from_secs(10 * 60);
const TIMEOUT: Duration = Duration::from_secs(20);
/// Longer than the account service remembers them.
const MARK_LIFETIME: Duration = Duration::from_secs(500 * 24 * 60 * 60);

/// Does that for ever, on servers that keep something and have an account
/// service.
pub async fn run(shared: Arc<Shared>) {
    if shared.config.accounts.is_empty() || shared.config.store.is_none() {
        return;
    }
    let mut interval = interval(INTERVAL);
    loop {
        interval.tick().await;
        if let Err(err) = look(&shared).await {
            eprintln!("cannot erase deleted accounts, trying again later: {err:#}");
        }
    }
}

async fn look(shared: &Shared) -> Result<()> {
    let Some(store) = &shared.config.store else {
        return Ok(());
    };
    let url = format!("{}/api/deleted", shared.config.accounts);
    let mut gone = Vec::new();
    // On a thread of its own, as looking up a name can take long, and the
    // server would wait for that before it stops.
    let (sender, answer) = oneshot::channel();
    std::thread::spawn(move || sender.send(ask(&url)));
    for user in answer.await?? {
        if store.get(&mark(&user)).await?.is_none() {
            gone.push(user);
        }
    }
    if gone.is_empty() {
        return Ok(());
    }
    forget(shared, &gone).await?;
    for user in &gone {
        let _guard = shared.recent.forget(user).await?;
        let lifetime = Some(MARK_LIFETIME);
        store.put(&mark(user), b"", ABSENT, lifetime).await?;
    }
    println!("erased {} deleted accounts", gone.len());
    Ok(())
}

pub fn mark(user: &[u8; 32]) -> String {
    format!("forgotten.{}", hex(user))
}

fn ask(url: &str) -> Result<Vec<[u8; 32]>> {
    let request = ureq::get(url)
        .config()
        .max_redirects(0)
        .timeout_global(Some(TIMEOUT));
    let answer: Value = request.build().call()?.body_mut().read_json()?;
    let accounts = answer["accounts"].as_array().context("no accounts")?;
    let ids = accounts.iter().filter_map(|it| parse_user(it.as_str()?));
    Ok(ids.collect())
}

/// Doing this again finishes what was interrupted.
async fn forget(shared: &Shared, gone: &[[u8; 32]]) -> Result<()> {
    for user in gone {
        if let Some(members) = &shared.config.members {
            let now = SystemTime::now();
            for code in shared.access.made(user) {
                // Without a maker it would count as an owner's.
                members.withdraw(&code, now).await?;
            }
            members.forget(user, now).await?;
        }
        if shared.access.knows(user) {
            shared.access.forget(user).await?;
        }
    }
    shared.enforce();
    if let Some(histories) = &shared.histories {
        for scope in histories.scopes().await? {
            let mut history = histories.open(&scope, now_ms()).await?;
            let owner = scope.strip_prefix(INBOX).and_then(|it| it.get(..64));
            if owner
                .and_then(parse_user)
                .is_some_and(|it| gone.contains(&it))
            {
                drop(history.clear().await?);
                continue;
            }
            let is_theirs = |user: &[u8]| gone.iter().any(|it| it == user);
            let erased = history.erase(now_ms(), |it| is_theirs(&it.user)).await?;
            shared.announce(&scope, erased).await?;
        }
    }
    if let Some(directory) = &shared.directory {
        for user in gone {
            directory.forget(user).await?;
        }
    }
    Ok(())
}
