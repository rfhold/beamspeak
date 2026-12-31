use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::path::Path;

use anyhow::{Context, Result, ensure};
use beamspeak_core::{Identity, hex};
use keyring::{Entry, Error};
use zeroize::Zeroizing;

use super::Profile;

const UNAVAILABLE: &str = "Cannot access the BeamSpeak OS keyring. Unlock your login keychain or start Secret Service on Linux. For headless use, --identity selects a plaintext key file.";

impl Profile {
    pub(crate) fn keyring_identity(&self) -> Result<Identity> {
        // keyring defaults to a nonpersistent mock on unsupported systems.
        ensure!(
            cfg!(any(target_os = "linux", target_os = "macos", windows)),
            "OS keyring unsupported on this system; --identity selects a plaintext key file"
        );
        let entry = Entry::new("BeamSpeak", "desktop-identity").context(UNAVAILABLE)?;
        load(&self.0, &entry).with_context(|| format!("BeamSpeak profile {}", self.0.display()))
    }
}

fn read_file(path: &Path) -> Result<Option<Zeroizing<Vec<u8>>>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => ensure!(meta.is_file(), "{} is not a regular file", path.display()),
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    Ok(Some(Zeroizing::new(fs::read(path)?)))
}

fn read_entry(entry: &Entry) -> Result<Option<Identity>> {
    match entry.get_secret() {
        Ok(bytes) => {
            let bytes = Zeroizing::new(bytes);
            Ok(Some(
                Identity::from_device(&bytes).context("Damaged keyring identity")?,
            ))
        }
        Err(Error::NoEntry) => Ok(None),
        Err(e) => Err(e).context(UNAVAILABLE),
    }
}

fn load(path: &Path, entry: &Entry) -> Result<Identity> {
    fs::create_dir_all(path.parent().context("Missing profile directory")?)?;
    // Both clients must finish verification and migration before another launch reads.
    let lock = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path.with_extension("lock"))?;
    lock.lock()?;

    let marker = path.with_extension("pub");
    let expected = read_file(&marker)?;
    let legacy = read_file(path)?;
    let identity = match read_entry(entry)? {
        Some(identity) => identity,
        None => {
            ensure!(
                expected.is_none()
                    && (legacy.is_some() || !path.with_added_extension("room").try_exists()?),
                "BeamSpeak identity missing from OS keyring; restore the original credential"
            );
            let candidate = match &legacy {
                Some(bytes) => Identity::from_seed(
                    bytes
                        .as_slice()
                        .try_into()
                        .context("Damaged identity.key")?,
                ),
                None => Identity::generate()?,
            };
            let mut credential = Zeroizing::new([0u8; 64]);
            credential[..32].copy_from_slice(&candidate.seed());
            credential[32..].copy_from_slice(&Identity::generate()?.seed());
            entry
                .set_secret(credential.as_slice())
                .context(UNAVAILABLE)?;
            let check = Zeroizing::new(entry.get_secret().context(UNAVAILABLE)?);
            ensure!(
                check.as_slice() == credential.as_slice(),
                "OS keyring did not retain both keys"
            );
            let stored = read_entry(entry)?.context("OS keyring did not retain the identity")?;
            ensure!(
                stored.public_key() == candidate.public_key(),
                "OS keyring returned a different identity"
            );
            stored
        }
    };

    if let Some(bytes) = &legacy {
        let seed = Zeroizing::new(identity.seed());
        ensure!(
            bytes.as_slice() == seed.as_slice(),
            "identity.key differs from OS keyring; keeping both"
        );
    }
    let public = hex(&identity.public_key());
    if let Some(expected) = expected {
        ensure!(
            expected.as_slice() == public.as_bytes(),
            "OS keyring does not match identity.pub"
        );
    } else {
        let mut file = File::create_new(marker)?;
        file.write_all(public.as_bytes())?;
        file.sync_all()?;
    }
    if legacy.is_some() {
        ensure!(
            read_file(path)? == legacy,
            "identity.key changed during migration"
        );
        fs::remove_file(path)
            .context("Identity saved to OS keyring; failed to remove plaintext identity.key")?;
    }
    Ok(identity)
}

#[cfg(test)]
mod tests {
    use keyring::{credential::CredentialApi, mock::MockCredential};

    use super::*;

    fn fixture(test: impl FnOnce(&Path, &Entry)) {
        let dir = std::env::temp_dir().join(format!(
            "beamspeak-{}",
            hex(&Identity::generate().unwrap().public_key())
        ));
        fs::create_dir(&dir).unwrap();
        let entry = Entry::new_with_credential(Box::<MockCredential>::default());
        test(&dir.join("identity.key"), &entry);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_saved_room_alone_prevents_replacing_a_missing_key() {
        fixture(|path, entry| {
            fs::write(
                path.with_added_extension("room"),
                "wss://example.test\nmusic",
            )
            .unwrap();
            assert!(load(path, entry).is_err());
            assert!(matches!(entry.get_secret(), Err(Error::NoEntry)));
        });
    }

    #[test]
    fn simultaneous_launches_share_one_identity() {
        fixture(|path, entry| {
            let launch = || load(path, entry).unwrap().public_key();
            std::thread::scope(|scope| {
                let other = scope.spawn(launch);
                assert_eq!(launch(), other.join().unwrap());
            });
            assert!(!path.exists());
        });
    }

    #[test]
    fn migrates_once_and_recovers_from_interrupted_cleanup() {
        fixture(|path, entry| {
            let original = Identity::generate().unwrap();
            fs::write(path.with_extension("alias"), "Sam").unwrap();
            for _ in 0..2 {
                fs::write(path, original.seed()).unwrap();
                assert_eq!(
                    load(path, entry).unwrap().public_key(),
                    original.public_key()
                );
                assert!(!path.exists());
            }
            assert_eq!(
                fs::read_to_string(path.with_extension("alias")).unwrap(),
                "Sam"
            );
            assert_eq!(
                load(path, entry).unwrap().public_key(),
                original.public_key()
            );
        });
    }

    #[test]
    fn refuses_missing_damaged_or_replaced_credentials() {
        fixture(|path, entry| {
            load(path, entry).unwrap();
            entry.delete_credential().unwrap();
            assert!(load(path, entry).is_err());
            assert!(matches!(entry.get_secret(), Err(Error::NoEntry)));
            for bytes in [vec![1; 31], vec![2; 32], vec![3; 64]] {
                entry.set_secret(&bytes).unwrap();
                assert!(load(path, entry).is_err());
                assert!(entry.get_secret().unwrap() == bytes);
            }
            assert!(!path.exists());
        });
    }

    #[test]
    fn preserves_damaged_or_conflicting_files() {
        fixture(|path, entry| {
            fs::write(path, "damaged").unwrap();
            assert!(load(path, entry).is_err());
            assert!(matches!(entry.get_secret(), Err(Error::NoEntry)));
            assert_eq!(fs::read(path).unwrap(), b"damaged");
            fs::write(path, [1; 32]).unwrap();
            entry.set_secret(&[2; 32]).unwrap();
            assert!(load(path, entry).is_err());
            assert!(fs::read(path).unwrap() == [1; 32]);
            assert!(entry.get_secret().unwrap() == [2; 32]);
        });
    }

    struct DiscardWrites;

    impl CredentialApi for DiscardWrites {
        fn set_secret(&self, _: &[u8]) -> keyring::Result<()> {
            Ok(())
        }
        fn get_secret(&self) -> keyring::Result<Vec<u8>> {
            Err(Error::NoEntry)
        }
        fn delete_credential(&self) -> keyring::Result<()> {
            unreachable!()
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    }

    #[test]
    fn unavailable_keyring_or_failed_readback_keeps_plaintext() {
        fixture(|path, entry| {
            let mock = entry
                .get_credential()
                .downcast_ref::<MockCredential>()
                .unwrap();
            mock.set_error(Error::PlatformFailure(Box::new(std::io::Error::other(
                "locked",
            ))));
            assert!(load(path, entry).is_err());
            assert!(!path.exists());
            fs::write(path, [3; 32]).unwrap();
            let broken = Entry::new_with_credential(Box::new(DiscardWrites));
            assert!(load(path, &broken).is_err());
            assert!(fs::read(path).unwrap() == [3; 32]);
            assert!(!path.with_extension("pub").exists());
        });
    }
}
