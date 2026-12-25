//! Command-line options that all desktop clients share.

use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use beamspeak_core::{Identity, clean_alias, put_first};
use beamspeak_voice::proximity::Hearing;
use beamspeak_voice::vad::VoiceGate;

use crate::{Config, Hex, Recognizer, SystemAudio};

/// Where a server listens unless told otherwise.
pub const DEFAULT_SERVER: &str = "ws://127.0.0.1:8080";

#[derive(Debug, Clone, clap::Args)]
pub struct ClientArgs {
    /// Server to connect to, `ws://` or `wss://`, or an invite link.
    /// [default: ws://127.0.0.1:8080]
    pub url: Option<String>,

    /// File with your secret key, created if missing. Whoever has the file
    /// is you. [default: beamspeak/identity.key in your config directory]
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
    pub fn load_identity(&self) -> Result<Identity> {
        let path = self.identity_path()?;
        load_or_create(&path).with_context(|| path.display().to_string())
    }

    fn identity_path(&self) -> Result<PathBuf> {
        let path = self.identity.clone().or_else(default_path);
        path.context("no home directory; use --identity")
    }

    /// The alias to use, which is kept next to the key it belongs to.
    pub fn load_alias(&self) -> String {
        if let Some(alias) = &self.alias {
            return clean_alias(alias);
        }
        let path = self
            .identity_path()
            .map(|path| path.with_extension("alias"));
        let saved = path.ok().and_then(|path| fs::read_to_string(path).ok());
        clean_alias(&saved.unwrap_or_default())
    }

    pub fn save_alias(&self, alias: &str) -> Result<()> {
        Ok(fs::write(
            self.identity_path()?.with_extension("alias"),
            clean_alias(alias),
        )?)
    }

    /// The servers that the user connected to, the last one first.
    pub fn load_servers(&self) -> Vec<String> {
        let path = self
            .identity_path()
            .map(|path| path.with_extension("server"));
        let saved = path.ok().and_then(|path| fs::read_to_string(path).ok());
        let saved = saved.unwrap_or_default();
        let servers = saved.lines().map(str::trim).filter(|it| !it.is_empty());
        servers.map(String::from).collect()
    }

    /// Keeps the URL of a server for the next time.
    pub fn save_server(&self, server: &str) -> Result<()> {
        let mut servers = self.load_servers();
        put_first(&mut servers, server);
        let path = self.identity_path()?.with_extension("server");
        Ok(fs::write(path, servers.join("\n"))?)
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
            direct_voice: self.direct_voice,
            hearing,
        }
    }
}

fn default_path() -> Option<PathBuf> {
    Some(dirs::config_dir()?.join("beamspeak/identity.key"))
}

fn load_or_create(path: &Path) -> Result<Identity> {
    match fs::read(path) {
        Ok(bytes) => {
            let seed = <[u8; 32]>::try_from(bytes).ok();
            Ok(Identity::from_seed(seed.context("not a key file")?))
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {
            let identity = Identity::generate()?;
            if let Some(directory) = path.parent() {
                fs::create_dir_all(directory)?;
            }
            let mut options = fs::OpenOptions::new();
            options.write(true).create_new(true);
            // Readable by the user alone, as everything in this place is on Windows.
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            options.open(path)?.write_all(&identity.seed())?;
            Ok(identity)
        }
        Err(err) => Err(err.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_is_kept_private_and_never_overwritten() {
        let dir = std::env::temp_dir().join(format!("beamspeak-{}", std::process::id()));
        let path = dir.join("nested/identity.key");
        let created = load_or_create(&path).unwrap();
        let loaded = load_or_create(&path).unwrap();
        assert_eq!(created.public_key(), loaded.public_key());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        fs::write(&path, "damaged").unwrap();
        assert!(load_or_create(&path).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"damaged");
        fs::remove_dir_all(&dir).unwrap();
    }
}
