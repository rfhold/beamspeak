//! What a client keeps about its user: a key, an alias and some servers.

use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use beamspeak_core::{Identity, clean_alias, put_first};

#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod secure;

/// Settings named after the profile's original key path.
#[derive(Debug, Clone)]
pub struct Profile(PathBuf);

impl Profile {
    pub fn remember_keys(&self, identity: Identity) -> Identity {
        identity.with_archive(Records(self.0.with_extension("keys")))
    }

    /// Whoever has the file at `key` is this user.
    pub fn new(key: PathBuf) -> Self {
        Self(key)
    }

    /// Creates the key if it is missing.
    pub fn identity(&self) -> Result<Identity> {
        load_or_create(&self.0).with_context(|| self.0.display().to_string())
    }

    pub fn alias(&self) -> String {
        clean_alias(&self.read("alias"))
    }

    pub fn save_alias(&self, alias: &str) -> Result<()> {
        Ok(fs::write(
            self.0.with_extension("alias"),
            clean_alias(alias),
        )?)
    }

    /// The servers that the user connected to, the last one first.
    pub fn servers(&self) -> Vec<String> {
        let saved = self.read("server");
        let servers = saved.lines().map(str::trim).filter(|it| !it.is_empty());
        servers.map(String::from).collect()
    }

    /// Keeps the URL of a server for the next time.
    pub fn save_server(&self, server: &str) -> Result<()> {
        let mut servers = self.servers();
        put_first(&mut servers, server);
        Ok(fs::write(
            self.0.with_extension("server"),
            servers.join("\n"),
        )?)
    }

    /// Whether the desktop client goes on when its window is closed.
    pub fn keeps_running(&self) -> bool {
        self.read("running").trim() == "yes"
    }

    pub fn save_keep_running(&self, on: bool) -> Result<()> {
        let value = if on { "yes" } else { "no" };
        Ok(fs::write(self.0.with_extension("running"), value)?)
    }

    pub fn door(&self) -> PathBuf {
        self.0.with_extension("door")
    }

    fn read(&self, extension: &str) -> String {
        fs::read_to_string(self.0.with_extension(extension)).unwrap_or_default()
    }
}

struct Records(PathBuf);

impl beamspeak_core::Archive for Records {
    fn read(&self, name: &str) -> Option<Vec<u8>> {
        fs::read(self.0.join(name)).ok()
    }

    fn write(&self, name: &str, data: &[u8]) -> bool {
        let save = || -> std::io::Result<()> {
            fs::create_dir_all(&self.0)?;
            let mut file = tempfile::NamedTempFile::new_in(&self.0)?;
            file.write_all(data)?;
            file.as_file().sync_all()?;
            file.persist_noclobber(self.0.join(name))?;
            #[cfg(unix)]
            fs::File::open(&self.0)?.sync_all()?;
            Ok(())
        };
        save().is_ok()
    }

    fn remove(&self, name: &str) {
        let _ = fs::remove_file(self.0.join(name));
    }

    fn prune(&self, now_ms: u64) {
        let Ok(files) = fs::read_dir(&self.0) else {
            return;
        };
        for file in files.flatten() {
            let name = file.file_name();
            let Some(name) = name.to_str() else { continue };
            if name.len() == 64
                && name.bytes().all(|b| b.is_ascii_hexdigit())
                && file.file_type().is_ok_and(|ty| ty.is_file())
                && let Some(record) = self.read(name)
                && beamspeak_core::key_expired(&record, now_ms)
            {
                self.remove(name);
            }
        }
    }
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
