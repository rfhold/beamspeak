//! Messages that channels keep.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use beamspeak_protocol as pb;
use beamspeak_protocol::Message;
use beamspeak_store::{ABSENT, ATTEMPTS, Store};
use futures_util::{StreamExt, TryStreamExt, stream};
use tokio::sync::OwnedMutexGuard;

use crate::people::is_private;

/// The longest messages have to fit into one [`pb::History`].
const PAGE: u64 = 40;
/// 30 days, for what is written to people who may be away.
const PRIVATE_SECONDS: u64 = 30 * 24 * 60 * 60;
/// How much to ask of the store at once.
const PARALLEL: usize = 32;
/// Forget about channels that nobody uses once there are this many.
const MAX_IDLE: usize = 1000;

pub struct Histories {
    store: Store,
    channels: Mutex<HashMap<String, Slot>>,
}

type Slot = Arc<tokio::sync::Mutex<Option<Channel>>>;

/// How long a channel keeps messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Keep {
    pub on: bool,
    /// Zero for good.
    pub seconds: u64,
}

/// What is left of an erased message. Its place stays, as numbers have no gaps.
fn erased(event: pb::TextEvent) -> pb::TextEvent {
    pb::TextEvent {
        scope: event.scope,
        number: event.number,
        timestamp_ms: event.timestamp_ms,
        expires_ms: event.expires_ms,
        erased: true,
        ..Default::default()
    }
}

/// Holding one keeps everyone else from adding messages to the channel.
pub struct Open(OwnedMutexGuard<Option<Channel>>);

struct Channel {
    store: Store,
    /// Its name, as a part of keys.
    key: String,
    keep: Keep,
    /// The numbers of the messages there are. Some may have expired.
    numbers: Range<u64>,
}

impl Histories {
    pub fn new(store: Store) -> Self {
        let channels = Mutex::default();
        Self { store, channels }
    }

    /// Waits until nobody else has it open.
    pub async fn open(&self, scope: &str, now_ms: i64) -> Result<Open> {
        let slot = {
            let mut channels = self.channels.lock().unwrap();
            if channels.len() >= MAX_IDLE {
                channels.retain(|_, slot| Arc::strong_count(slot) > 1);
            }
            Arc::clone(channels.entry(scope.into()).or_default())
        };
        let mut channel = slot.lock_owned().await;
        if channel.is_none() {
            *channel = Some(Channel::load(self.store.clone(), scope, now_ms).await?);
        }
        Ok(Open(channel))
    }

    /// Every scope with messages.
    pub async fn scopes(&self) -> Result<Vec<String>> {
        let mut scopes = Vec::new();
        for key in self.store.keys("log").await? {
            let name = key.split('.').nth(1).and_then(decode);
            let name = name.with_context(|| format!("{key} is of no channel"))?;
            // Those of one channel are next to each other.
            if scopes.last() != Some(&name) {
                scopes.push(name);
            }
        }
        Ok(scopes)
    }
}

impl Open {
    fn channel(&mut self) -> &mut Channel {
        self.0.as_mut().expect("it is loaded when opened")
    }

    pub fn keep(&mut self) -> Keep {
        self.channel().keep
    }

    /// The number of the latest message, or zero.
    pub fn newest(&mut self) -> u64 {
        let numbers = &self.channel().numbers;
        if numbers.is_empty() {
            0
        } else {
            numbers.end - 1
        }
    }

    /// Saves a message, which gets its number here. Returns what to send out:
    /// also any messages before it that were saved without anyone hearing of
    /// it, such as when the connection to the store broke.
    pub async fn add(&mut self, mut event: pb::TextEvent) -> Result<Vec<pb::TextEvent>> {
        let channel = self.channel();
        if channel.keep.seconds > 0 {
            event.expires_ms = event.timestamp_ms + channel.keep.milliseconds();
        }
        let lifetime = channel.keep.lifetime();
        let mut news = Vec::new();
        for _ in 0..ATTEMPTS {
            event.number = channel.numbers.end;
            let key = channel.message(event.number);
            let value = event.encode_to_vec();
            let saved = channel.store.put(&key, &value, ABSENT, lifetime).await?;
            if saved.is_none() {
                news.extend(channel.read(event.number, event.timestamp_ms).await?);
            }
            channel.numbers.end += 1;
            if saved.is_some() {
                news.push(event);
                return Ok(news);
            }
        }
        bail!("others keep adding messages")
    }

    /// The messages after `after`, or else before `before`, or else the latest.
    /// And whether there are more.
    pub async fn page(
        &mut self,
        after: u64,
        before: u64,
        now_ms: i64,
    ) -> Result<(Vec<pb::TextEvent>, bool)> {
        let channel = self.channel();
        let Range { start, end } = channel.numbers;
        let wanted = if after > 0 {
            let from = after.saturating_add(1).clamp(start, end);
            from..(from + PAGE).min(end)
        } else {
            let to = if before > 0 {
                before.clamp(start, end)
            } else {
                end
            };
            to.saturating_sub(PAGE).max(start)..to
        };
        let more = match after {
            0 => wanted.start > start,
            _ => wanted.end < end,
        };
        let count = wanted.end - wanted.start;
        let channel = &*channel;
        let found = stream::iter(wanted).map(|number| channel.read(number, now_ms));
        let found: Vec<_> = found.buffered(PARALLEL).try_collect().await?;
        let messages: Vec<_> = found.into_iter().flatten().collect();
        // Messages expire in order, so nothing is left before a gap.
        let expired = after == 0 && (messages.len() as u64) < count;
        Ok((messages, more && !expired))
    }

    /// The message with this number, unless it is gone.
    pub async fn get(&mut self, number: u64, now_ms: i64) -> Result<Option<pb::TextEvent>> {
        let event = self.channel().read(number, now_ms).await?;
        Ok(event.filter(|it| !it.erased))
    }

    /// Erases those messages that `is_meant` picks, and returns what to send to
    /// everyone who may have them.
    pub async fn erase(
        &mut self,
        now_ms: i64,
        is_meant: impl Fn(&pb::TextEvent) -> bool + Sync,
    ) -> Result<Vec<pb::TextEvent>> {
        let channel = &*self.channel();
        let is_meant = &is_meant;
        let work = stream::iter(channel.numbers.clone());
        let work = work.map(|number| channel.erase_one(number, now_ms, is_meant));
        let erased: Vec<_> = work.buffered(PARALLEL).try_collect().await?;
        Ok(erased.into_iter().flatten().collect())
    }

    /// As [`Self::erase`], for one message.
    pub async fn erase_one(&mut self, number: u64, now_ms: i64) -> Result<Option<pb::TextEvent>> {
        self.channel().erase_one(number, now_ms, &|_| true).await
    }

    /// Deletes every message, and how long to keep them.
    pub async fn clear(&mut self) -> Result<()> {
        let channel = self.channel();
        let messages = channel.numbers.clone();
        let keys = messages.map(|number| channel.message(number));
        for key in keys.chain([format!("keep.{}", channel.key)]) {
            if let Some(entry) = channel.store.get(&key).await? {
                channel.store.delete(&key, entry.revision).await?;
            }
        }
        channel.numbers.start = channel.numbers.end;
        Ok(())
    }

    /// Has the channel keep messages like this from now on. Those it has never
    /// stay longer than that either.
    pub async fn set_keep(&mut self, keep: Keep, now_ms: i64) -> Result<()> {
        let channel = self.channel();
        let key = format!("keep.{}", channel.key);
        // So that whoever loads the channel next finishes this if it fails.
        channel.store.set(&key, &keep.write(true)).await?;
        channel.keep = keep;
        channel.shorten(now_ms).await?;
        channel.store.set(&key, &keep.write(false)).await
    }
}

impl Channel {
    async fn load(store: Store, scope: &str, now_ms: i64) -> Result<Self> {
        let key = encode(scope);
        let place = format!("keep.{key}");
        let keep = store.get(&place).await?;
        let keep = keep.map(|it| Keep::read(&it.value)).transpose()?;
        let (keep, unfinished) = keep.unwrap_or_else(|| (Keep::usual(scope), false));
        let names = store.keys(&format!("log.{key}")).await?;
        let number = |name: Option<&String>| name?.rsplit('.').next()?.parse::<u64>().ok();
        let numbers = match (number(names.first()), number(names.last())) {
            (Some(first), Some(last)) => first..last + 1,
            // More than any number before, as those grow more slowly.
            _ => now_ms.max(1) as u64..now_ms.max(1) as u64,
        };
        let mut channel = Self {
            store,
            key,
            keep,
            numbers,
        };
        if unfinished {
            channel.shorten(now_ms).await?;
            channel.store.set(&place, &keep.write(false)).await?;
        }
        Ok(channel)
    }

    fn message(&self, number: u64) -> String {
        // As wide as numbers get, so that keys are in order.
        format!("log.{}.{number:020}", self.key)
    }

    async fn read(&self, number: u64, now_ms: i64) -> Result<Option<pb::TextEvent>> {
        let Some(entry) = self.store.get(&self.message(number)).await? else {
            return Ok(None);
        };
        let event = pb::TextEvent::decode(&entry.value[..]).context("a damaged message")?;
        let is_over = event.expires_ms > 0 && event.expires_ms <= now_ms;
        Ok((!is_over).then_some(event))
    }

    async fn erase_one(
        &self,
        number: u64,
        now_ms: i64,
        is_meant: &(impl Fn(&pb::TextEvent) -> bool + Sync),
    ) -> Result<Option<pb::TextEvent>> {
        let key = self.message(number);
        for _ in 0..ATTEMPTS {
            let Some(entry) = self.store.get(&key).await? else {
                return Ok(None);
            };
            let event = pb::TextEvent::decode(&entry.value[..]).context("a damaged message")?;
            let left = event.expires_ms - now_ms;
            if event.erased || event.expires_ms > 0 && left <= 0 || !is_meant(&event) {
                return Ok(None);
            }
            let lifetime = event.expires_ms > 0;
            let lifetime = lifetime.then(|| Duration::from_millis(left as u64));
            let event = erased(event);
            let value = event.encode_to_vec();
            let put = self.store.put(&key, &value, entry.revision, lifetime);
            if put.await?.is_some() {
                return Ok(Some(event));
            }
        }
        bail!("{key} keeps changing")
    }

    /// Applies the limit to the messages that are there.
    async fn shorten(&mut self, now_ms: i64) -> Result<()> {
        let keep = self.keep;
        if keep
            == (Keep {
                on: true,
                seconds: 0,
            })
        {
            return Ok(());
        }
        let channel = &*self;
        // In order, so that an interruption leaves no gaps.
        let work = stream::iter(self.numbers.clone());
        let work = work.map(|number| channel.shorten_one(number, now_ms));
        work.buffered(PARALLEL).try_collect::<()>().await?;
        if !keep.on {
            self.numbers.start = self.numbers.end;
        }
        Ok(())
    }

    async fn shorten_one(&self, number: u64, now_ms: i64) -> Result<()> {
        let key = self.message(number);
        for _ in 0..ATTEMPTS {
            let Some(entry) = self.store.get(&key).await? else {
                return Ok(());
            };
            let mut event = pb::TextEvent::decode(&entry.value[..]).context("a damaged message")?;
            let end = event.timestamp_ms + self.keep.milliseconds();
            let done = if !self.keep.on || end <= now_ms {
                self.store.delete(&key, entry.revision).await?
            } else if event.expires_ms > 0 && event.expires_ms <= end {
                true
            } else {
                event.expires_ms = end;
                let left = Duration::from_millis((end - now_ms) as u64);
                let value = event.encode_to_vec();
                let put = self.store.put(&key, &value, entry.revision, Some(left));
                put.await?.is_some()
            };
            if done {
                return Ok(());
            }
        }
        bail!("{key} keeps changing")
    }
}

impl Keep {
    /// Until someone decides.
    fn usual(scope: &str) -> Self {
        let on = is_private(scope);
        let seconds = if on { PRIVATE_SECONDS } else { 0 };
        Self { on, seconds }
    }

    fn lifetime(self) -> Option<Duration> {
        (self.seconds > 0).then(|| Duration::from_secs(self.seconds))
    }

    fn milliseconds(self) -> i64 {
        self.seconds as i64 * 1000
    }

    fn write(self, unfinished: bool) -> Vec<u8> {
        let keep = match self {
            Self { on: false, .. } => "nothing".into(),
            Self { seconds: 0, .. } => "forever".into(),
            Self { seconds, .. } => seconds.to_string(),
        };
        let mark = if unfinished { " unfinished" } else { "" };
        format!("{keep}{mark}").into()
    }

    fn read(value: &[u8]) -> Result<(Self, bool)> {
        let text = std::str::from_utf8(value)?;
        let (keep, unfinished) = match text.strip_suffix(" unfinished") {
            Some(keep) => (keep, true),
            None => (text, false),
        };
        let (on, seconds) = match keep {
            "nothing" => (false, 0),
            "forever" => (true, 0),
            seconds => (true, seconds.parse().context("a damaged limit")?),
        };
        Ok((Self { on, seconds }, unfinished))
    }
}

/// Any name as a word that keys may have.
fn encode(name: &str) -> String {
    let bytes = name.bytes().map(|byte| match byte {
        byte if byte.is_ascii_alphanumeric() => char::from(byte).to_string(),
        byte => format!("={byte:02x}"),
    });
    bytes.collect()
}

/// The opposite of [`encode`].
fn decode(word: &str) -> Option<String> {
    let mut parts = word.split('=');
    let mut bytes = parts.next()?.as_bytes().to_vec();
    for part in parts {
        bytes.push(u8::from_str_radix(part.get(..2)?, 16).ok()?);
        bytes.extend(part[2..].bytes());
    }
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u64 = 24 * 60 * 60;

    fn now_ms() -> i64 {
        crate::connection::now_ms()
    }

    fn keep(seconds: u64) -> Keep {
        Keep { on: true, seconds }
    }

    fn said(text: &str, age: u64) -> pb::TextEvent {
        pb::TextEvent {
            text: text.into(),
            timestamp_ms: now_ms() - age as i64 * 1000,
            ..Default::default()
        }
    }

    async fn texts(open: &mut Open, after: u64, before: u64) -> (Vec<String>, bool) {
        let (messages, more) = open.page(after, before, now_ms()).await.unwrap();
        (messages.into_iter().map(|it| it.text).collect(), more)
    }

    #[tokio::test]
    async fn pages_lead_through_everything_in_both_directions() {
        let store = Store::memory().unwrap();
        let histories = Histories::new(store.clone());
        let mut open = histories.open("a b.c", now_ms()).await.unwrap();
        assert_eq!((open.keep(), open.newest()), (Keep::default(), 0));
        open.set_keep(keep(0), now_ms()).await.unwrap();
        assert_eq!(texts(&mut open, 0, 0).await, (vec![], false));
        let mut numbers = Vec::new();
        for index in 0..100 {
            let news = open.add(said(&index.to_string(), 0)).await.unwrap();
            numbers.push(news[0].number);
        }
        drop(open);

        // Also after a restart.
        let histories = Histories::new(store);
        let mut open = histories.open("a b.c", now_ms()).await.unwrap();
        assert_eq!((open.keep(), open.newest()), (keep(0), numbers[99]));
        let range = |range: Range<u32>| range.map(|it| it.to_string()).collect::<Vec<_>>();
        assert_eq!(texts(&mut open, 0, 0).await, (range(60..100), true));
        let second = texts(&mut open, 0, numbers[60]).await;
        assert_eq!(second, (range(20..60), true));
        let last = texts(&mut open, 0, numbers[20]).await;
        assert_eq!(last, (range(0..20), false));
        let missed = texts(&mut open, numbers[49], 0).await;
        assert_eq!(missed, (range(50..90), true));
        let rest = texts(&mut open, numbers[89], 0).await;
        assert_eq!(rest, (range(90..100), false));
        for odd in [1, numbers[99], u64::MAX] {
            let (_, more) = texts(&mut open, odd, 0).await;
            assert_eq!(more, odd == 1);
        }
    }

    #[tokio::test]
    async fn shorter_limits_apply_to_old_messages_and_longer_ones_do_not() {
        let store = Store::memory().unwrap();
        let histories = Histories::new(store.clone());
        let mut open = histories.open("lobby", now_ms()).await.unwrap();
        open.set_keep(keep(0), now_ms()).await.unwrap();
        for (text, days) in [("oldest", 9), ("older", 5), ("new", 0)] {
            open.add(said(text, days * DAY)).await.unwrap();
        }
        open.set_keep(keep(7 * DAY), now_ms()).await.unwrap();
        let (left, _) = texts(&mut open, 0, 0).await;
        assert_eq!(left, ["older", "new"]);
        open.set_keep(keep(30 * DAY), now_ms()).await.unwrap();
        let later = now_ms() + 3 * DAY as i64 * 1000;
        let (messages, _) = open.page(0, 0, later).await.unwrap();
        assert_eq!(messages.len(), 1, "it was only to stay for a week");

        let newest = open.newest();
        open.set_keep(Keep::default(), now_ms()).await.unwrap();
        assert_eq!(texts(&mut open, 0, 0).await, (vec![], false));
        assert!(store.keys("log").await.unwrap().is_empty());
        open.set_keep(keep(0), now_ms()).await.unwrap();
        let news = open.add(said("again", 0)).await.unwrap();
        assert!(news[0].number > newest);
    }

    #[tokio::test]
    async fn erased_messages_leave_only_their_place() {
        let store = Store::memory().unwrap();
        let histories = Histories::new(store.clone());
        let now = now_ms();
        for scope in ["lobby", "direct/ab ü=", "a.b"] {
            let mut open = histories.open(scope, now).await.unwrap();
            open.set_keep(keep(DAY), now).await.unwrap();
            for text in ["one", "two", "three"] {
                open.add(said(text, 0)).await.unwrap();
            }
        }
        let mut scopes = histories.scopes().await.unwrap();
        scopes.sort();
        assert_eq!(scopes, ["a.b", "direct/ab ü=", "lobby"]);

        let mut open = histories.open("lobby", now).await.unwrap();
        let erased = open.erase(now, |it| it.text == "two").await.unwrap();
        let [gone] = &erased[..] else {
            panic!("{erased:?}");
        };
        assert!(gone.erased && gone.text.is_empty() && gone.expires_ms > now);
        assert_eq!(open.get(gone.number, now).await.unwrap(), None);
        assert_eq!(open.erase_one(gone.number, now).await.unwrap(), None);
        let (left, _) = texts(&mut open, 0, 0).await;
        assert_eq!(left, ["one", "", "three"]);
        open.clear().await.unwrap();
        assert_eq!(texts(&mut open, 0, 0).await, (vec![], false));
        assert_eq!(histories.scopes().await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn an_interrupted_change_is_finished_later() {
        let store = Store::memory().unwrap();
        let histories = Histories::new(store.clone());
        let mut open = histories.open("lobby", now_ms()).await.unwrap();
        open.set_keep(keep(0), now_ms()).await.unwrap();
        open.add(said("old", 2 * DAY)).await.unwrap();
        let limit = keep(DAY).write(true);
        store.set("keep.lobby", &limit).await.unwrap();
        let histories = Histories::new(store.clone());
        let mut open = histories.open("lobby", now_ms()).await.unwrap();
        assert_eq!(open.keep(), keep(DAY));
        assert!(store.keys("log").await.unwrap().is_empty());
        let stored = store.get("keep.lobby").await.unwrap().unwrap();
        assert_eq!(stored.value, keep(DAY).write(false));
    }

    #[tokio::test]
    async fn what_was_saved_unnoticed_is_still_sent_out() {
        let store = Store::memory().unwrap();
        let histories = [Histories::new(store.clone()), Histories::new(store)];
        let now = now_ms();
        let mut one = histories[0].open("lobby", now).await.unwrap();
        one.set_keep(keep(0), now).await.unwrap();
        let mut other = histories[1].open("lobby", now).await.unwrap();
        one.add(said("first", 0)).await.unwrap();
        let news = other.add(said("second", 0)).await.unwrap();
        let news: Vec<_> = news.iter().map(|it| it.text.as_str()).collect();
        assert_eq!(news, ["first", "second"]);
        let (all, _) = texts(&mut other, 0, 0).await;
        assert_eq!(all, ["first", "second"]);
    }
}
