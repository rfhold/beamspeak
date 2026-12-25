use std::time::Duration;

use anyhow::{Context, Result};
use async_nats::jetstream::context::PublishErrorKind;
use async_nats::jetstream::kv::{self, CreateErrorKind};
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
        let options = async_nats::ConnectOptions::new().name("beamspeak");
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

    /// Asks the stream's leader. Other copies may lag behind, and the usual
    /// way to read a bucket asks any of them.
    pub async fn get(&self, key: &str) -> Result<Option<Entry>> {
        let subject = self.subject(key);
        let stream = &self.bucket.stream;
        let message = match stream.get_last_raw_message_by_subject(&subject).await {
            Ok(message) => message,
            Err(err) if err.kind() == LastRawMessageErrorKind::NoMessageFound => return Ok(None),
            Err(err) => return Err(err.into()),
        };
        let headers = &message.headers;
        // Set by whoever deleted it, or by NATS when it expired.
        let gone =
            headers.get("KV-Operation").is_some() || headers.get("Nats-Marker-Reason").is_some();
        Ok((!gone).then(|| Entry {
            value: message.payload.to_vec(),
            revision: message.sequence,
        }))
    }

    pub async fn keys(&self, prefix: &str) -> Result<Vec<String>> {
        let filter = self.subject(&format!("{prefix}.>"));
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
        let value = value.to_vec().into();
        if revision == ABSENT {
            let created = match lifetime {
                Some(lifetime) => self.bucket.create_with_ttl(key, value, lifetime).await,
                None => self.bucket.create(key, value).await,
            };
            return match created {
                Ok(revision) => Ok(Some(revision)),
                Err(err) if err.kind() == CreateErrorKind::AlreadyExists => Ok(None),
                Err(err) => Err(err.into()),
            };
        }
        let mut headers = HeaderMap::new();
        headers.insert(
            header::NATS_EXPECTED_LAST_SUBJECT_SEQUENCE,
            revision.to_string(),
        );
        if let Some(lifetime) = lifetime {
            headers.insert(header::NATS_MESSAGE_TTL, lifetime.as_secs().to_string());
        }
        let subject = self.subject(key);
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
