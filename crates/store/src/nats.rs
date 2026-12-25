use std::env;
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result};
use async_nats::jetstream::context::PublishErrorKind;
use async_nats::jetstream::kv;
use async_nats::jetstream::message::StreamMessage;
use async_nats::jetstream::stream::LastRawMessageErrorKind;
use async_nats::jetstream::{self, Context as JetStream};
use async_nats::{HeaderMap, ServerAddr, header};
use futures_util::TryStreamExt;
use tokio::time::{Instant, sleep};

use crate::{ABSENT, Entry};

/// How long to remember that something was deleted, for those who missed it.
const MARKER_LIFETIME: Duration = Duration::from_secs(60 * 60);
const TIMEOUT: Duration = Duration::from_secs(5);
/// NATS servers that have just started need a while to agree on a leader.
const PATIENCE: Duration = Duration::from_secs(30);
const RETRY: Duration = Duration::from_millis(500);

pub struct Nats {
    jetstream: JetStream,
    bucket: kv::Store,
}

impl Nats {
    pub async fn open(servers: &str, bucket: &str, copies: usize) -> Result<Self> {
        let servers = servers.split(',').map(|it| it.trim().parse());
        let servers: Vec<ServerAddr> = servers.collect::<Result<_, _>>()?;
        let mut options = async_nats::ConnectOptions::new().name("beamspeak");
        if let (Ok(user), Ok(password)) = (env::var("NATS_USER"), env::var("NATS_PASSWORD")) {
            options = options.user_and_password(user, password);
        }
        let client = options.connect(servers).await.context("NATS")?;
        let mut jetstream = jetstream::new(client);
        jetstream.set_timeout(TIMEOUT);
        let config = kv::Config {
            bucket: bucket.into(),
            history: 1,
            num_replicas: copies,
            limit_markers: Some(MARKER_LIFETIME),
            ..Default::default()
        };
        let end = Instant::now() + PATIENCE;
        loop {
            if let Ok(bucket) = jetstream.get_key_value(bucket).await {
                return Ok(Self { jetstream, bucket });
            }
            match jetstream.create_key_value(config.clone()).await {
                Ok(bucket) => return Ok(Self { jetstream, bucket }),
                Err(err) if Instant::now() > end => return Err(err.into()),
                Err(_) => sleep(RETRY).await,
            }
        }
    }

    pub async fn get(&self, key: &str) -> Result<Option<Entry>> {
        let message = self.latest(key).await?;
        Ok(message.filter(|it| !is_marker(it)).map(|message| {
            let lifetime = message.headers.get(header::NATS_MESSAGE_TTL);
            let lifetime = lifetime.and_then(|it| it.as_str().parse().ok());
            let age = SystemTime::now().duration_since(message.time.into());
            let age = age.unwrap_or_default();
            Entry {
                value: message.payload.to_vec(),
                revision: message.sequence,
                lifetime: lifetime.map(|it| Duration::from_secs(it).saturating_sub(age)),
            }
        }))
    }

    /// Asks the stream's leader. Other copies may lag behind, and the usual
    /// way to read a bucket asks any of them.
    async fn latest(&self, key: &str) -> Result<Option<StreamMessage>> {
        let subject = self.subject(key);
        let stream = &self.bucket.stream;
        match stream.get_last_raw_message_by_subject(&subject).await {
            Ok(message) => Ok(Some(message)),
            Err(err) if err.kind() == LastRawMessageErrorKind::NoMessageFound => Ok(None),
            Err(err) => Err(err.into()),
        }
    }

    pub async fn keys(&self, prefix: &str) -> Result<Vec<String>> {
        let filter = match prefix {
            "" => self.subject(">"),
            _ => self.subject(&format!("{prefix}.>")),
        };
        let subjects = self.bucket.stream.info_with_subjects(filter).await?;
        let subjects: Vec<(String, usize)> = subjects.try_collect().await?;
        let start = self.bucket.prefix.len();
        let keys = subjects.into_iter().map(|(it, _)| it[start..].to_string());
        let mut keys: Vec<String> = keys.collect();
        keys.sort_unstable();
        Ok(keys)
    }

    pub async fn put(
        &self,
        key: &str,
        value: &[u8],
        revision: u64,
        lifetime: Option<Duration>,
    ) -> Result<Option<u64>> {
        let done = self.publish(key, value, revision, lifetime).await?;
        if done.is_some() || revision != ABSENT {
            return Ok(done);
        }
        // What was deleted may have left a marker. The library can replace those
        // as well, but forgets the lifetime then.
        match self.latest(key).await? {
            Some(message) if is_marker(&message) => {
                self.publish(key, value, message.sequence, lifetime).await
            }
            _ => Ok(None),
        }
    }

    async fn publish(
        &self,
        key: &str,
        value: &[u8],
        revision: u64,
        lifetime: Option<Duration>,
    ) -> Result<Option<u64>> {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::NATS_EXPECTED_LAST_SUBJECT_SEQUENCE,
            revision.to_string(),
        );
        if let Some(lifetime) = lifetime {
            headers.insert(header::NATS_MESSAGE_TTL, lifetime.as_secs().to_string());
        }
        let (subject, value) = (self.subject(key), value.to_vec().into());
        let sent = self.jetstream.publish_with_headers(subject, headers, value);
        match sent.await?.await {
            Ok(ack) => Ok(Some(ack.sequence)),
            Err(err) if err.kind() == PublishErrorKind::WrongLastSequence => Ok(None),
            Err(err) => Err(err.into()),
        }
    }

    pub async fn delete(&self, key: &str, revision: u64) -> Result<bool> {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::NATS_EXPECTED_LAST_SUBJECT_SEQUENCE,
            revision.to_string(),
        );
        headers.insert("KV-Operation", "PURGE");
        headers.insert(header::NATS_ROLLUP, "sub");
        headers.insert(
            header::NATS_MESSAGE_TTL,
            MARKER_LIFETIME.as_secs().to_string(),
        );
        let subject = self.subject(key);
        let sent = self
            .jetstream
            .publish_with_headers(subject, headers, "".into());
        match sent.await?.await {
            Ok(_) => Ok(true),
            Err(err) if err.kind() == PublishErrorKind::WrongLastSequence => Ok(false),
            Err(err) => Err(err.into()),
        }
    }

    fn subject(&self, key: &str) -> String {
        format!("{}{key}", self.bucket.prefix)
    }
}

/// Whether this only says that something was deleted or has expired.
fn is_marker(message: &StreamMessage) -> bool {
    let headers = &message.headers;
    headers.get("KV-Operation").is_some() || headers.get("Nats-Marker-Reason").is_some()
}
