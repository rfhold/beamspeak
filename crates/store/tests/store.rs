//! Both kinds of store do the same. NATS is only tried if
//! `BEAMSPEAK_TEST_NATS` says where it is; see `scripts/test-nats.sh`.

use std::time::Duration;

use beamspeak_store::{ABSENT, Lease, Store, copy};
use tokio::time::{sleep, timeout};

fn unique() -> String {
    let now = std::time::UNIX_EPOCH.elapsed().unwrap();
    format!("test-{}-{}", std::process::id(), now.as_nanos())
}

fn file() -> Store {
    let folder = std::env::temp_dir().join(unique());
    std::fs::create_dir(&folder).unwrap();
    Store::file(&folder.join("store.sqlite")).unwrap()
}

async fn nats() -> Option<Store> {
    let servers = std::env::var("BEAMSPEAK_TEST_NATS").ok()?;
    let copies = servers.split(',').count();
    Some(Store::nats(&servers, &unique(), copies).await.unwrap())
}

async fn all() -> Vec<Store> {
    [Some(file()), nats().await].into_iter().flatten().collect()
}

#[tokio::test]
async fn changes_need_the_latest_revision() {
    for store in all().await {
        assert_eq!(store.get("a.b").await.unwrap(), None);
        let first = store.put("a.b", b"1", ABSENT, None).await.unwrap().unwrap();
        assert_eq!(store.put("a.b", b"x", ABSENT, None).await.unwrap(), None);
        let second = store.put("a.b", b"2", first, None).await.unwrap().unwrap();
        assert!(second > first);
        assert_eq!(store.put("a.b", b"x", first, None).await.unwrap(), None);
        assert!(!store.delete("a.b", first).await.unwrap());
        let entry = store.get("a.b").await.unwrap().unwrap();
        assert_eq!((&*entry.value, entry.revision), (&b"2"[..], second));
        assert!(store.delete("a.b", second).await.unwrap());
        assert_eq!(store.get("a.b").await.unwrap(), None);
        assert_eq!(store.put("a.b", b"x", second, None).await.unwrap(), None);
        let third = store.put("a.b", b"3", ABSENT, None).await.unwrap().unwrap();
        assert!(third > second, "revisions are never used again");
    }
}

#[tokio::test]
async fn keys_are_listed_in_order_by_prefix() {
    for store in all().await {
        for key in ["a.2", "a.1.x", "a", "ab.1", "a-b.1", "a.10"] {
            store.put(key, b"", ABSENT, None).await.unwrap().unwrap();
        }
        assert_eq!(store.keys("a").await.unwrap(), ["a.1.x", "a.10", "a.2"]);
        assert!(store.keys("nothing").await.unwrap().is_empty());
        for key in ["", ".", "a.", "a b", "a.*", "a.>", "é"] {
            assert!(store.get(key).await.is_err(), "{key}");
        }
    }
}

#[tokio::test]
async fn values_expire_and_can_get_other_lifetimes() {
    const SECOND: Option<Duration> = Some(Duration::from_secs(1));
    for store in all().await {
        store
            .put("brief", b"", ABSENT, SECOND)
            .await
            .unwrap()
            .unwrap();
        let kept = store
            .put("kept", b"", ABSENT, SECOND)
            .await
            .unwrap()
            .unwrap();
        store.put("kept", b"", kept, None).await.unwrap().unwrap();
        let cut = store.put("cut", b"", ABSENT, None).await.unwrap().unwrap();
        store.put("cut", b"", cut, SECOND).await.unwrap().unwrap();
        assert!(store.get("brief").await.unwrap().is_some());
        sleep(Duration::from_secs(3)).await;
        assert_eq!(store.get("brief").await.unwrap(), None);
        assert_eq!(store.get("cut").await.unwrap(), None);
        assert!(store.get("kept").await.unwrap().is_some());
        let again = store.put("brief", b"", ABSENT, None).await.unwrap();
        assert!(again.is_some(), "its place is free again");
    }
}

#[tokio::test]
async fn a_lease_has_one_holder() {
    for store in all().await {
        let first = Lease::acquire(store.clone(), "lease", "first").await;
        let next = Lease::acquire(store.clone(), "lease", "second");
        let mut next = std::pin::pin!(next);
        let early = timeout(Duration::from_secs(2), &mut next).await;
        assert!(early.is_err(), "two have it");
        first.release().await;
        let mut second = timeout(Duration::from_secs(2), next).await.unwrap();

        // It lasts while it is kept, and passes on if its holder vanishes.
        let third = Lease::acquire(store.clone(), "lease", "third");
        let mut third = std::pin::pin!(third);
        tokio::select! {
            () = second.keep() => panic!("lost it"),
            _ = &mut third => panic!("two have it"),
            () = sleep(Duration::from_secs(21)) => {}
        }
        let _third = timeout(Duration::from_secs(21), third).await.unwrap();
        let lost = timeout(Duration::from_secs(3), second.keep()).await;
        assert!(lost.is_ok(), "the second still thinks it has it");
    }
}

#[tokio::test]
async fn a_file_keeps_everything() {
    let folder = std::env::temp_dir().join(unique());
    std::fs::create_dir(&folder).unwrap();
    let path = folder.join("store.sqlite");
    let first = Store::file(&path).unwrap();
    let revision = first.put("a", b"1", ABSENT, None).await.unwrap().unwrap();
    drop(first);
    let entry = Store::file(&path).unwrap().get("a").await.unwrap().unwrap();
    assert_eq!((entry.value, entry.revision), (b"1".to_vec(), revision));
    std::fs::remove_dir_all(folder).unwrap();
}

#[tokio::test]
async fn places_are_files_or_buckets() {
    let path = std::env::temp_dir().join(unique());
    let place = path.to_str().unwrap();
    let store = Store::open(place).await.unwrap();
    store.set("a", b"1").await.unwrap();
    store.set("a", b"2").await.unwrap();
    let again = Store::open(place).await.unwrap();
    assert_eq!(again.get("a").await.unwrap().unwrap().value, b"2");
    assert!(!again.is_shared());
    for bad in ["nats://", "nats://host", "nats://host/"] {
        assert!(Store::open(bad).await.is_err(), "{bad}");
    }
    let memory = Store::memory().unwrap();
    memory.set("a", b"1").await.unwrap();
    assert_eq!(Store::memory().unwrap().get("a").await.unwrap(), None);
    if let Ok(servers) = std::env::var("BEAMSPEAK_TEST_NATS") {
        let place = format!("{servers}/{}", unique());
        Store::open(&place)
            .await
            .unwrap()
            .set("a", b"1")
            .await
            .unwrap();
        let again = Store::open(&place).await.unwrap();
        assert_eq!(again.get("a").await.unwrap().unwrap().value, b"1");
        assert!(again.is_shared());
    }
}

#[tokio::test]
async fn copies_have_everything_but_the_lease() {
    let day = Duration::from_secs(24 * 60 * 60);
    for from in all().await {
        for to in all().await {
            assert!(copy(&from, &to).await.is_err(), "nothing to copy");
            from.set("lease", b"someone").await.unwrap();
            for index in 0..1200 {
                let key = format!("log.{index:04}");
                from.set(&key, key.as_bytes()).await.unwrap();
            }
            let gone = from.get("log.0007").await.unwrap().unwrap();
            from.delete("log.0007", gone.revision).await.unwrap();
            from.put("brief", b"x", ABSENT, Some(day)).await.unwrap();
            assert_eq!(copy(&from, &to).await.unwrap(), 1200);
            let keys = to.keys("").await.unwrap();
            assert_eq!(keys.len(), 1200);
            assert_eq!((&*keys[0], &*keys[8]), ("brief", "log.0008"));
            let brief = to.get("brief").await.unwrap().unwrap();
            let left = brief.lifetime.unwrap();
            assert!(
                left <= day && left > day - Duration::from_secs(60),
                "{left:?}"
            );
            assert_eq!(to.get("log.0008").await.unwrap().unwrap().lifetime, None);
            // As if it had been interrupted.
            let missing = to.get("log.0100").await.unwrap().unwrap();
            to.delete("log.0100", missing.revision).await.unwrap();
            copy(&from, &to).await.unwrap();
            assert_eq!(to.keys("").await.unwrap(), keys);
            to.set("log.0100", b"other").await.unwrap();
            assert!(copy(&from, &to).await.is_err(), "it has something else");
            for key in from.keys("").await.unwrap() {
                if let Some(entry) = from.get(&key).await.unwrap() {
                    from.delete(&key, entry.revision).await.unwrap();
                }
            }
        }
    }
}

#[tokio::test]
async fn lifetimes_also_apply_where_something_was_deleted() {
    for store in all().await {
        let first = store.put("a", b"1", ABSENT, None).await.unwrap().unwrap();
        assert!(store.delete("a", first).await.unwrap());
        let brief = Some(Duration::from_secs(2));
        store.put("a", b"2", ABSENT, brief).await.unwrap().unwrap();
        assert!(store.get("a").await.unwrap().unwrap().lifetime.is_some());
        sleep(Duration::from_secs(4)).await;
        assert_eq!(store.get("a").await.unwrap(), None);
    }
}
