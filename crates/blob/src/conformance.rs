//! The S3 behaviours pscale relies on, as one suite any [`Transport`] can run: the fake in
//! every gate, the `object_store` adapter over its in-memory store in every gate, and the real
//! S3 client against RustFS or S3 when an endpoint is given. A behaviour only the fake has is a
//! defect, and a divergence fails the run.

use bytes::Bytes;
use futures_util::future::join_all;

use crate::{BlobError, ByteRange, ObjectKey, PutCondition, Transport};

/// One case's outcome: its name and `Err(why)` when the store disagreed.
pub type Outcome = (&'static str, Result<(), String>);

fn key(prefix: &str, name: &str) -> ObjectKey {
    ObjectKey::new(&format!("{prefix}/{name}")).expect("conformance keys are valid")
}

fn check(ok: bool, why: impl FnOnce() -> String) -> Result<(), String> {
    if ok { Ok(()) } else { Err(why()) }
}

/// Run every case under `prefix`, which must be empty and unique to this run.
pub async fn run(t: &dyn Transport, prefix: &str) -> Vec<Outcome> {
    vec![
        ("create_absent_then_present", create(t, prefix).await),
        ("cas_match_and_stale", cas(t, prefix).await),
        ("cas_missing", cas_missing(t, prefix).await),
        ("read_after_write", read_after_write(t, prefix).await),
        ("ranges", ranges(t, prefix).await),
        ("missing_and_delete", missing_and_delete(t, prefix).await),
        ("race_create_16", race_create(t, prefix).await),
        ("list_pages", list(t, prefix).await),
    ]
}

async fn create(t: &dyn Transport, prefix: &str) -> Result<(), String> {
    let k = key(prefix, "create");
    t.put(&k, Bytes::from_static(b"one"), PutCondition::IfAbsent)
        .await
        .map_err(|e| e.to_string())?;
    let second = t
        .put(&k, Bytes::from_static(b"two"), PutCondition::IfAbsent)
        .await;
    check(second == Err(BlobError::PreconditionFailed), || {
        format!("second create: {second:?}")
    })?;
    let body = t
        .get(&k, ByteRange::Full)
        .await
        .map_err(|e| e.to_string())?
        .bytes;
    check(body == "one", || {
        format!("body after refused create: {body:?}")
    })
}

async fn cas(t: &dyn Transport, prefix: &str) -> Result<(), String> {
    let k = key(prefix, "cas");
    let v1 = t
        .put(&k, Bytes::from_static(b"v1"), PutCondition::None)
        .await
        .map_err(|e| e.to_string())?;
    let v2 = t
        .put(
            &k,
            Bytes::from_static(b"v2"),
            PutCondition::IfMatch(v1.clone()),
        )
        .await
        .map_err(|e| e.to_string())?;
    check(v2 != v1, || "If-Match success kept the old Version".into())?;
    let stale = t
        .put(&k, Bytes::from_static(b"v3"), PutCondition::IfMatch(v1))
        .await;
    check(stale == Err(BlobError::PreconditionFailed), || {
        format!("stale If-Match: {stale:?}")
    })?;
    let body = t
        .get(&k, ByteRange::Full)
        .await
        .map_err(|e| e.to_string())?
        .bytes;
    check(body == "v2", || {
        format!("body after stale If-Match: {body:?}")
    })
}

async fn cas_missing(t: &dyn Transport, prefix: &str) -> Result<(), String> {
    // A real version of the backend's own kind (an ETag, a generation), stale once deleted.
    let k = key(prefix, "cas-missing");
    let tag = t
        .put(&k, Bytes::from_static(b"v0"), PutCondition::IfAbsent)
        .await
        .map_err(|e| e.to_string())?;
    t.delete(&k).await.map_err(|e| e.to_string())?;
    let missing = t
        .put(&k, Bytes::from_static(b"x"), PutCondition::IfMatch(tag))
        .await;
    check(missing == Err(BlobError::PreconditionFailed), || {
        format!("If-Match on a missing key: {missing:?}")
    })
}

async fn read_after_write(t: &dyn Transport, prefix: &str) -> Result<(), String> {
    let k = key(prefix, "raw");
    t.put(&k, Bytes::from_static(b"old"), PutCondition::None)
        .await
        .map_err(|e| e.to_string())?;
    let tag = t
        .put(&k, Bytes::from_static(b"new!"), PutCondition::None)
        .await
        .map_err(|e| e.to_string())?;
    let got = t
        .get(&k, ByteRange::Full)
        .await
        .map_err(|e| e.to_string())?;
    check(
        got.bytes == "new!" && got.version == tag && got.object_len == 4,
        || format!("{got:?}"),
    )?;
    let head = t.head(&k).await.map_err(|e| e.to_string())?;
    check(head.version == tag && head.len == 4, || format!("{head:?}"))
}

async fn ranges(t: &dyn Transport, prefix: &str) -> Result<(), String> {
    let k = key(prefix, "ranges");
    let body: Vec<u8> = (0..=255u8).cycle().take(1000).collect();
    t.put(&k, Bytes::from(body.clone()), PutCondition::None)
        .await
        .map_err(|e| e.to_string())?;
    let span = ByteRange::span(100, 32).map_err(|e| e.to_string())?;
    let got = t.get(&k, span).await.map_err(|e| e.to_string())?;
    check(
        got.bytes == body[100..132] && got.offset == 100 && got.object_len == 1000,
        || {
            format!(
                "span: offset {} len {} of {}",
                got.offset,
                got.bytes.len(),
                got.object_len
            )
        },
    )?;
    let tail = ByteRange::span(990, 32).map_err(|e| e.to_string())?;
    let got = t.get(&k, tail).await.map_err(|e| e.to_string())?;
    check(got.bytes == body[990..], || {
        format!("span past the end: {} bytes", got.bytes.len())
    })?;
    let past = t
        .get(&k, ByteRange::span(1000, 1).map_err(|e| e.to_string())?)
        .await;
    check(
        past.as_ref().err() == Some(&BlobError::RangeNotSatisfiable),
        || format!("past end: {past:?}"),
    )?;
    let got = t
        .get(&k, ByteRange::suffix(24).map_err(|e| e.to_string())?)
        .await
        .map_err(|e| e.to_string())?;
    check(
        got.bytes == body[976..] && got.offset == 976 && got.object_len == 1000,
        || format!("suffix: offset {} len {}", got.offset, got.bytes.len()),
    )?;
    let got = t
        .get(&k, ByteRange::suffix(4000).map_err(|e| e.to_string())?)
        .await
        .map_err(|e| e.to_string())?;
    check(got.bytes == body && got.offset == 0, || {
        format!("long suffix: {} bytes", got.bytes.len())
    })
}

async fn missing_and_delete(t: &dyn Transport, prefix: &str) -> Result<(), String> {
    let k = key(prefix, "gone");
    let get = t.get(&k, ByteRange::Full).await;
    check(get.as_ref().err() == Some(&BlobError::NotFound), || {
        format!("GET missing: {get:?}")
    })?;
    let head = t.head(&k).await;
    check(head.as_ref().err() == Some(&BlobError::NotFound), || {
        format!("HEAD missing: {head:?}")
    })?;
    t.delete(&k)
        .await
        .map_err(|e| format!("DELETE missing: {e}"))?;
    t.put(&k, Bytes::from_static(b"x"), PutCondition::IfAbsent)
        .await
        .map_err(|e| e.to_string())?;
    t.delete(&k).await.map_err(|e| e.to_string())?;
    let gone = t.get(&k, ByteRange::Full).await;
    check(gone.as_ref().err() == Some(&BlobError::NotFound), || {
        format!("GET after DELETE: {gone:?}")
    })?;
    let again = t
        .put(&k, Bytes::from_static(b"y"), PutCondition::IfAbsent)
        .await;
    check(again.is_ok(), || format!("create after delete: {again:?}"))
}

async fn race_create(t: &dyn Transport, prefix: &str) -> Result<(), String> {
    let k = key(prefix, "race");
    let racers = (0..16u8).map(|i| t.put(&k, Bytes::from(vec![i; 8]), PutCondition::IfAbsent));
    let results = join_all(racers).await;
    let wins = results.iter().filter(|r| r.is_ok()).count();
    let lost = results
        .iter()
        .filter(|r| matches!(r, Err(BlobError::PreconditionFailed | BlobError::Conflict)))
        .count();
    check(wins == 1 && lost == 15, || {
        format!("{wins} won, {lost} lost: {results:?}")
    })
}

async fn list(t: &dyn Transport, prefix: &str) -> Result<(), String> {
    let dir = format!("{prefix}/list");
    for name in ["b", "a", "c"] {
        t.put(
            &key(&dir, name),
            Bytes::from_static(b"."),
            PutCondition::None,
        )
        .await
        .map_err(|e| e.to_string())?;
    }
    t.put(
        &key(prefix, "listx"),
        Bytes::from_static(b"."),
        PutCondition::None,
    )
    .await
    .map_err(|e| e.to_string())?;
    let scope = format!("{dir}/");
    // LIST: conformance only; checks S3's order, prefix filter and start-after.
    let page = t.list(&scope, None).await.map_err(|e| e.to_string())?;
    let names: Vec<_> = page
        .keys
        .iter()
        .map(|k| k.as_str().rsplit('/').next().unwrap_or(""))
        .collect();
    check(names == ["a", "b", "c"] && !page.truncated, || {
        format!("{names:?}")
    })?;
    // LIST: conformance only; the page after a key.
    let after = t
        .list(&scope, Some(&key(&dir, "a")))
        .await
        .map_err(|e| e.to_string())?;
    check(
        after.keys.len() == 2 && after.keys[0] == key(&dir, "b"),
        || format!("{:?}", after.keys),
    )
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::{MemStore, VirtualTime, block_on};

    use crate::transport::Attempt;
    use crate::{Got, Head, ListPage, Version};

    /// A store that fails every request: every case must report it, none may pass.
    struct Down;

    impl Transport for Down {
        fn get(&self, _: &ObjectKey, _: ByteRange) -> Attempt<Got> {
            Box::pin(async { Err(BlobError::Server(500)) })
        }
        fn head(&self, _: &ObjectKey) -> Attempt<Head> {
            Box::pin(async { Err(BlobError::Server(500)) })
        }
        fn put(&self, _: &ObjectKey, _: Bytes, _: PutCondition) -> Attempt<Version> {
            Box::pin(async { Err(BlobError::Server(500)) })
        }
        fn delete(&self, _: &ObjectKey) -> Attempt<()> {
            Box::pin(async { Err(BlobError::Server(500)) })
        }
        fn list(&self, _: &str, _: Option<&ObjectKey>) -> Attempt<ListPage> {
            Box::pin(async { Err(BlobError::Server(500)) })
        }
    }

    /// A store that ignores conditions, ranges and prefixes, as a careless S3 clone might.
    struct Careless(MemStore);

    impl Transport for Careless {
        fn get(&self, key: &ObjectKey, _: ByteRange) -> Attempt<Got> {
            self.0.get(key, ByteRange::Full)
        }
        fn head(&self, key: &ObjectKey) -> Attempt<Head> {
            let inner = self.0.head(key);
            Box::pin(async move {
                inner.await.map(|h| Head {
                    len: h.len + 1,
                    version: h.version,
                })
            })
        }
        fn put(&self, key: &ObjectKey, body: Bytes, _: PutCondition) -> Attempt<Version> {
            let inner = self.0.put(key, body, PutCondition::None);
            Box::pin(async move { inner.await.map(|_| Version::new("\"same\"")) })
        }
        fn delete(&self, _: &ObjectKey) -> Attempt<()> {
            Box::pin(async { Ok(()) })
        }
        fn list(&self, _: &str, _: Option<&ObjectKey>) -> Attempt<ListPage> {
            // LIST: test transport that ignores the prefix.
            self.0.list("", None)
        }
    }

    #[test]
    fn a_store_that_is_down_fails_every_case() {
        let time = VirtualTime::new();
        let outcomes = block_on(&time, run(&Down, "down"));
        assert!(outcomes.iter().all(|(_, o)| o.is_err()), "{outcomes:?}");
    }

    #[test]
    fn a_careless_store_fails_every_case() {
        let time = VirtualTime::new();
        let store = Careless(MemStore::new(Arc::new(time.clone()), 1));
        let outcomes = block_on(&time, run(&store, "careless"));
        for (name, outcome) in &outcomes {
            assert!(outcome.is_err(), "{name} passed a store that ignores it");
        }
    }

    #[test]
    fn the_fake_passes_every_case() {
        let time = VirtualTime::new();
        let store = MemStore::new(Arc::new(time.clone()), 1);
        for (name, outcome) in block_on(&time, run(&store, "conf")) {
            assert_eq!(outcome, Ok(()), "{name}");
        }
    }
}
