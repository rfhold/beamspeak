//! Command-line options that all desktop clients share.

use std::path::PathBuf;

use anyhow::{Context, Result};
use beamspeak_core::{Identity, clean_alias};
use beamspeak_voice::proximity::Hearing;
use beamspeak_voice::vad::VoiceGate;

use crate::{Config, Hex, Profile, Recognizer, SystemAudio};

/// Where a server listens unless told otherwise.
pub const DEFAULT_SERVER: &str = "ws://127.0.0.1:8080";

#[derive(Debug, Clone, clap::Args)]
pub struct ClientArgs {
    /// Server to connect to, `ws://` or `wss://`, or an invite link.
    /// [default: ws://127.0.0.1:8080]
    pub url: Option<String>,

    /// Use a plaintext secret key file instead of the OS keyring.
    /// Created if missing. Anyone with the file can impersonate you.
    #[arg(long)]
    pub identity: Option<PathBuf>,

    /// What others should call you. Remembered for the next time.
    #[arg(long)]
    pub alias: Option<String>,

    /// How loud you must be to transmit, in decibels below full scale.
    #[arg(long, default_value_t = VoiceGate::DEFAULT_DB, allow_negative_numbers = true)]
    pub gate: f32,

    /// Use voice even on servers that do not relay it. There, others in voice
    /// can see your IP address.
    #[arg(long)]
    pub direct_voice: bool,

    /// Show people what you say as text. Hex, running on this computer,
    /// recognizes the speech. The text goes to whoever could hear you.
    #[arg(long)]
    pub captions: bool,

    /// Recognize speech with the model in this GGUF file instead of Hex.
    #[cfg(feature = "speech-model")]
    #[arg(long, value_name = "FILE")]
    pub speech_model: Option<PathBuf>,
}

impl ClientArgs {
    pub fn profile(&self) -> Result<Profile> {
        let path = self.identity.clone().or_else(default_path);
        Ok(Profile::new(
            path.context("no home directory; use --identity")?,
        ))
    }

    pub fn load_identity(&self) -> Result<Identity> {
        let profile = self.profile()?;
        let identity = if let Some(path) = &self.identity {
            if profile.last_room().is_some() || !profile.servers().is_empty() {
                anyhow::ensure!(
                    path.is_file(),
                    "restore the original identity file before connecting"
                );
            }
            profile.identity()?
        } else {
            profile.keyring_identity()?
        };
        Ok(profile.remember_keys(identity))
    }

    /// The alias to use, kept in the profile settings.
    pub fn load_alias(&self) -> String {
        match &self.alias {
            Some(alias) => clean_alias(alias),
            None => self.profile().map(|it| it.alias()).unwrap_or_default(),
        }
    }

    pub fn save_alias(&self, alias: &str) -> Result<()> {
        self.profile()?.save_alias(alias)
    }

    /// See [`Profile::servers`].
    pub fn load_servers(&self) -> Vec<String> {
        self.profile().map(|it| it.servers()).unwrap_or_default()
    }

    pub fn save_server(&self, server: &str) -> Result<()> {
        self.profile()?.save_server(server)
    }

    /// See [`Profile::keeps_running`].
    pub fn load_keep_running(&self) -> bool {
        self.profile().is_ok_and(|it| it.keeps_running())
    }

    pub fn save_keep_running(&self, on: bool) -> Result<()> {
        self.profile()?.save_keep_running(on)
    }

    fn notifications_path(&self) -> Result<PathBuf> {
        let key = self
            .identity
            .clone()
            .or_else(default_path)
            .context("no home directory")?;
        Ok(key.with_added_extension("notifications"))
    }

    pub fn notifications(&self) -> bool {
        !self
            .notifications_path()
            .and_then(|path| Ok(std::fs::read(path)?))
            .is_ok_and(|value| value == b"no")
    }

    pub fn save_notifications(&self, on: bool) -> Result<()> {
        Ok(std::fs::write(
            self.notifications_path()?,
            if on { "yes" } else { "no" },
        )?)
    }

    /// The file that says how to reach a client without a window.
    pub fn door(&self) -> Result<PathBuf> {
        Ok(self.profile()?.door())
    }

    fn recognizer(&self) -> Box<dyn Recognizer> {
        #[cfg(feature = "speech-model")]
        if let Some(path) = &self.speech_model {
            return Box::new(crate::SpeechModel::new(path.clone()));
        }
        Box::new(Hex::default())
    }

    /// Settings for an engine that uses the system's sound devices.
    pub fn config(self, identity: Identity, hearing: Option<Hearing>) -> Config {
        let recognizer = Some(self.recognizer());
        let alias = self.load_alias();
        Config {
            url: self.url.unwrap_or_else(|| DEFAULT_SERVER.into()),
            identity,
            alias,
            pass: None,
            audio: Box::new(SystemAudio),
            recognizer,
            captions: self.captions,
            gate_db: self.gate,
            rings: true,
            direct_voice: self.direct_voice,
            hearing,
        }
    }
}

fn default_path() -> Option<PathBuf> {
    Some(dirs::config_dir()?.join("beamspeak/identity.key"))
}
