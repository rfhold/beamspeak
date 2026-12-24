//! Speech recognition by [Hex](https://github.com/anomalyco/hex), a dictation
//! program that other programs on the same computer can use. Its API is
//! described in `docs/streams.md` there.

use std::io::{BufRead, BufReader};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use ureq::http::{HeaderName, Response};
use ureq::{Agent, Body};

use crate::captions::{Recognizer, Utterance};
use crate::cli::user_directory;

const TIMEOUT: Duration = Duration::from_secs(5);
const STREAM_TOKEN: HeaderName = HeaderName::from_static("x-hex-stream-token");

/// Uses the running Hex, with the model and language chosen there.
pub struct Hex {
    agent: Agent,
}

impl Default for Hex {
    fn default() -> Self {
        let config = Agent::config_builder()
            // Requests carry a secret, which must not leave this computer.
            .proxy(None)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_global(Some(TIMEOUT));
        Self {
            agent: config.build().into(),
        }
    }
}

/// How to reach Hex, from a file that only its user can read.
#[derive(Deserialize)]
struct Access {
    port: u16,
    token: String,
}

impl Access {
    /// Read again for every utterance, since it changes when Hex restarts.
    fn find() -> Result<Self> {
        let data = user_directory("XDG_DATA_HOME", ".local/share");
        let path = data
            .context("no home directory")?
            .join("hex/local-api.json");
        let json = std::fs::read(path).context("Hex is not running")?;
        serde_json::from_slice(&json).context("cannot tell how to reach Hex")
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Created {
    id: u64,
    owner_token: String,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Event {
    /// The latest guess for the part that is not a segment yet.
    Partial {
        stable: String,
        tentative: String,
    },
    Segment {
        text: String,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct Finished {
    text: String,
}

#[derive(Deserialize)]
struct Refusal {
    code: String,
}

impl Recognizer for Hex {
    fn begin(&mut self) -> Result<Box<dyn Utterance + '_>> {
        let access = Access::find()?;
        let response = self
            .agent
            .post(format!("http://127.0.0.1:{}/streams", access.port))
            .header("Authorization", format!("Bearer {}", access.token))
            .content_type("application/json")
            .send(r#"{"sampleFormat":"f32le","sampleRate":16000}"#);
        // The file outlives Hex if that crashes.
        let created: Created = read(response.context("Hex is not running")?)?;
        let stream = Stream {
            agent: self.agent.clone(),
            url: format!("http://127.0.0.1:{}/streams/{}", access.port, created.id),
            access,
            token: created.owner_token,
            news: Arc::default(),
            finished: false,
        };
        stream.listen()?;
        Ok(Box::new(stream))
    }
}

struct Stream {
    agent: Agent,
    url: String,
    access: Access,
    token: String,
    /// The text so far, unless it was already taken from here.
    news: Arc<Mutex<Option<String>>>,
    finished: bool,
}

impl Stream {
    fn post(&self, action: &str, body: &[u8]) -> Result<Response<Body>> {
        let request = self
            .agent
            .post(format!("{}/{action}", self.url))
            .header("Authorization", format!("Bearer {}", self.access.token))
            .header(STREAM_TOKEN, &self.token)
            .content_type("application/octet-stream");
        accept(request.send(body)?)
    }

    /// Follows the text on another thread, until Hex ends the stream. It does
    /// that by itself if this program goes silent.
    fn listen(&self) -> Result<()> {
        let request = self
            .agent
            .get(format!("{}/events", self.url))
            .header("Authorization", format!("Bearer {}", self.access.token))
            .header(STREAM_TOKEN, &self.token);
        let request = request.config();
        // The text may take a while, but not the reply.
        let request = request
            .timeout_global(None)
            .timeout_recv_response(Some(TIMEOUT))
            .build();
        let events = accept(request.call()?)?.into_body().into_reader();
        let news = Arc::clone(&self.news);
        std::thread::Builder::new()
            .name("beamspeak-hex".into())
            .spawn(move || {
                let mut segments = String::new();
                for line in BufReader::new(events).lines().map_while(Result::ok) {
                    let Some(json) = line.strip_prefix("data:") else {
                        continue;
                    };
                    let text = match serde_json::from_str(json) {
                        Ok(Event::Partial { stable, tentative }) => {
                            join(&segments, &(stable + &tentative))
                        }
                        Ok(Event::Segment { text }) => {
                            segments = join(&segments, &text);
                            segments.clone()
                        }
                        Ok(Event::Other) | Err(_) => continue,
                    };
                    *news.lock().unwrap() = Some(text);
                }
            })?;
        Ok(())
    }
}

impl Utterance for Stream {
    fn hear(&mut self, pcm: &[f32]) -> Result<Option<String>> {
        let bytes: Vec<u8> = pcm.iter().flat_map(|sample| sample.to_le_bytes()).collect();
        self.post("audio", &bytes)?;
        Ok(self.news.lock().unwrap().take())
    }

    fn finish(mut self: Box<Self>) -> Result<String> {
        let Finished { text } = read(self.post("finish", &[])?)?;
        self.finished = true;
        Ok(text)
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        if !self.finished {
            // Otherwise Hex would refuse the next stream for a while.
            let _ = self.post("cancel", &[]);
        }
    }
}

fn accept(mut response: Response<Body>) -> Result<Response<Body>> {
    if response.status().is_success() {
        return Ok(response);
    }
    let refusal = response.body_mut().read_json().ok();
    match refusal.as_ref().map(|Refusal { code }| code.as_str()) {
        Some("stream-busy") => bail!("another program is using Hex"),
        Some("engine-unavailable") => bail!("dictation is off in Hex"),
        Some("model-not-loaded") => bail!("Hex has no speech model loaded"),
        Some(code) => bail!("Hex refused: {code}"),
        None => bail!("Hex refused: {}", response.status()),
    }
}

fn read<T: DeserializeOwned>(response: Response<Body>) -> Result<T> {
    let json = accept(response)?.into_body().read_json();
    json.context("Hex sent something unexpected")
}

fn join(before: &str, text: &str) -> String {
    format!("{before} {text}").trim().into()
}
