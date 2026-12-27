use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

use super::{ABSENT, Backend, Store, copy, sqlite::Sqlite};

#[tokio::test]
async fn import_keeps_revisions_and_expiry() {
    let dir = Fixture::new();
    let old = dir.open("old", None);
    let ttl = Duration::from_secs(600);
    old.put("one", b"value", ABSENT, Some(ttl))
        .await
        .unwrap()
        .unwrap();
    old.set("lease", b"skip").await.unwrap();
    old.set("deleted", b"gone").await.unwrap();
    assert!(old.delete("deleted", 3).await.unwrap());
    drop(old);
    let key = dir.0.join("key");
    let count = super::sqlite::import(&dir.0.join("old"), &dir.0.join("new"), &key).unwrap();
    assert_eq!(count, 1);
    let new = dir.open("new", Some(&key));
    let entry = new.get("one").await.unwrap().unwrap();
    assert_eq!(entry.value, b"value");
    assert_eq!(entry.revision, 1);
    assert!(entry.lifetime.unwrap() <= ttl);
    assert_eq!(new.put("one", b"next", 1, None).await.unwrap(), Some(4));
}

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let id = UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("store-{}-{id}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("key"), "ab".repeat(32)).unwrap();
        fs::write(dir.join("other"), "cd".repeat(32)).unwrap();
        Self(dir)
    }

    fn open(&self, name: &str, key: Option<&Path>) -> Store {
        Store(Backend::Sqlite(
            Sqlite::open(&self.0.join(name), key).unwrap(),
        ))
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[tokio::test]
async fn encrypted_wal_and_resumable_backup() {
    let dir = Fixture::new();
    let key = dir.0.join("key");
    let other = dir.0.join("other");
    let marker = b"private marker for WAL and database";
    let source = dir.open("live", Some(&key));
    source.set("one", marker).await.unwrap();
    source
        .put("two", marker, ABSENT, Some(Duration::from_secs(600)))
        .await
        .unwrap()
        .unwrap();
    let backup = dir.open("backup", Some(&other));
    backup.set("one", marker).await.unwrap();
    assert_eq!(copy(&source, &backup).await.unwrap(), 2);
    assert!(backup.get("two").await.unwrap().unwrap().lifetime.is_some());
    for name in ["live-wal", "backup-wal", "live", "backup"] {
        let bytes = fs::read(dir.0.join(name)).unwrap();
        assert!(!bytes.is_empty());
        assert!(!bytes.windows(marker.len()).any(|part| part == marker));
    }
    drop(backup);
    let path = dir.0.join("backup");
    assert!(Sqlite::open(&path, None).is_err());
    assert!(Sqlite::open(&path, Some(&key)).is_err());
    let again = dir.open("backup", Some(&other));
    assert_eq!(again.get("two").await.unwrap().unwrap().value, marker);
    again.set("one", b"changed").await.unwrap();
    assert!(copy(&source, &again).await.is_err());
}

#[tokio::test]
#[ignore = "cargo test --release -p beamspeak-store --lib store_timings -- --ignored --nocapture"]
async fn store_timings() {
    const N: usize = 3000;
    for encrypted in [false, true, true, false] {
        let dir = Fixture::new();
        let key = dir.0.join("key");
        let other = dir.0.join("other");
        let source = dir.open("live", encrypted.then_some(&key));
        let backup = dir.open("backup", encrypted.then_some(&other));
        let mut writes = Vec::with_capacity(N);
        let mut reads = Vec::with_capacity(N);
        for i in 0..N {
            let name = format!("message.{i:06}");
            let start = Instant::now();
            source
                .put(&name, &[42; 1024], ABSENT, None)
                .await
                .unwrap()
                .unwrap();
            writes.push(start.elapsed());
            let start = Instant::now();
            assert!(source.get(&name).await.unwrap().is_some());
            reads.push(start.elapsed());
        }
        let start = Instant::now();
        assert_eq!(copy(&source, &backup).await.unwrap(), N);
        let elapsed = start.elapsed();
        writes.sort_unstable();
        reads.sort_unstable();
        eprintln!(
            "encrypted={encrypted} put p50/p99 {:?}/{:?}, get p50/p99 {:?}/{:?}, copy {N} {elapsed:?}",
            writes[N / 2],
            writes[N * 99 / 100],
            reads[N / 2],
            reads[N * 99 / 100]
        );
    }
}
