use std::collections::VecDeque;
use std::time::Duration;

use super::*;
use crate::budget::ClassLimits;
use crate::mem::Faults;
use crate::{MemStore, VirtualTime, block_on};

/// What the scripted transport does with the next request.
#[derive(Clone, Debug)]
enum Step {
    Pass,
    /// Run it, then lose the answer.
    Lose,
    /// Fail before running it.
    Fail(BlobError),
}

/// A transport that follows a script, then passes everything to the fake.
struct Scripted {
    inner: MemStore,
    script: Mutex<VecDeque<Step>>,
}

impl Scripted {
    fn new(inner: MemStore, steps: &[Step]) -> Arc<Self> {
        Arc::new(Self {
            inner,
            script: Mutex::new(steps.iter().cloned().collect()),
        })
    }

    fn wrap<T: Send + 'static>(&self, run: Attempt<T>) -> Attempt<T> {
        let step = self
            .script
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(Step::Pass);
        Box::pin(async move {
            match step {
                Step::Pass => run.await,
                Step::Lose => run.await.and(Err(BlobError::Timeout)),
                Step::Fail(e) => Err(e),
            }
        })
    }
}

impl Transport for Scripted {
    fn get(&self, key: &ObjectKey, range: ByteRange) -> Attempt<Got> {
        self.wrap(self.inner.get(key, range))
    }
    fn head(&self, key: &ObjectKey) -> Attempt<Head> {
        self.wrap(self.inner.head(key))
    }
    fn put(&self, key: &ObjectKey, body: Bytes, condition: PutCondition) -> Attempt<Version> {
        self.wrap(self.inner.put(key, body, condition))
    }
    fn delete(&self, key: &ObjectKey) -> Attempt<()> {
        self.wrap(self.inner.delete(key))
    }
    fn list(&self, prefix: &str, after: Option<&ObjectKey>) -> Attempt<ListPage> {
        // LIST: test transport.
        self.wrap(self.inner.list(prefix, after))
    }
}

fn k(s: &str) -> ObjectKey {
    ObjectKey::new(s).unwrap()
}

fn setup(settings: BlobSettings) -> (VirtualTime, MemStore, Blob) {
    let time = VirtualTime::new();
    let store = MemStore::new(Arc::new(time.clone()), 11);
    let blob = Blob::new(Arc::new(store.clone()), Arc::new(time.clone()), settings, 5);
    (time, store, blob)
}

fn scripted(steps: &[Step]) -> (VirtualTime, MemStore, Blob) {
    scripted_with(steps, BlobSettings::default())
}

fn scripted_with(steps: &[Step], settings: BlobSettings) -> (VirtualTime, MemStore, Blob) {
    let time = VirtualTime::new();
    let store = MemStore::new(Arc::new(time.clone()), 11);
    let t = Scripted::new(store.clone(), steps);
    let blob = Blob::new(t, Arc::new(time.clone()), settings, 5);
    (time, store, blob)
}

const FG: Priority = Priority::Foreground;

#[test]
fn transient_failures_are_retried_and_every_attempt_is_metered() {
    let (time, store, blob) = setup(BlobSettings::default());
    store.poke(&k("a"), Bytes::from_static(b"abc"));
    store.set_faults(Faults {
        slowdown: 1.0,
        ..Faults::NONE
    });
    let out = block_on(&time, blob.get(&k("a"), ByteRange::Full, FG));
    assert_eq!(
        out,
        Err(BlobError::Exhausted(Box::new(BlobError::SlowDown)))
    );
    let m = blob.meter();
    assert_eq!(
        (m.count(Op::Get), m.retries, m.errors[Op::Get.index()]),
        (4, 3, 4)
    );
    assert_eq!(store.served(Op::Get), 4);
    assert!(time.now().as_nanos() > 0, "backoff slept between attempts");
}

#[test]
fn the_meter_matches_what_the_store_served_under_random_faults() {
    let (time, store, blob) = setup(BlobSettings::default());
    store.poke(&k("a"), Bytes::from_static(b"abc"));
    store.set_faults(Faults {
        slowdown: 0.2,
        server_error: 0.1,
        ..Faults::NONE
    });
    let ok = block_on(&time, async {
        let mut ok = 0;
        for _ in 0..500 {
            ok += usize::from(blob.get(&k("a"), ByteRange::Full, FG).await.is_ok());
            ok += usize::from(blob.head(&k("a"), FG).await.is_ok());
        }
        ok
    });
    let m = blob.meter();
    assert_eq!(m.count(Op::Get), store.served(Op::Get));
    assert_eq!(m.count(Op::Head), store.served(Op::Head));
    // P(4 failures in a row) = 0.3^4 < 1%: nearly every call succeeds.
    assert!(ok >= 980, "{ok}");
    assert_eq!(
        m.bytes_read,
        3 * (m.count(Op::Get) - m.errors[Op::Get.index()])
    );
}

#[test]
fn permanent_errors_are_not_retried() {
    let (time, store, blob) = setup(BlobSettings::default());
    assert_eq!(
        block_on(&time, blob.get(&k("none"), ByteRange::Full, FG)),
        Err(BlobError::NotFound)
    );
    store.poke(&k("a"), Bytes::from_static(b"abc"));
    let past = ByteRange::span(3, 1).unwrap();
    assert_eq!(
        block_on(&time, blob.get(&k("a"), past, FG)),
        Err(BlobError::RangeNotSatisfiable)
    );
    let stale = block_on(
        &time,
        blob.put_if_match(&k("a"), Bytes::new(), Version::new("\"x\""), FG),
    );
    assert_eq!(stale, Err(BlobError::PreconditionFailed));
    assert_eq!(blob.meter().retries, 0);
}

#[test]
fn a_lost_create_is_recognised_as_our_own() {
    let (time, store, blob) = scripted(&[Step::Lose]);
    let body = Bytes::from_static(b"manifest v1");
    let tag = block_on(&time, blob.put_if_absent(&k("m"), body.clone(), FG)).unwrap();
    assert_eq!(store.peek(&k("m")), Some(body));
    let m = blob.meter();
    // The lost PUT, the refused retry, and one GET to read it back.
    assert_eq!((m.count(Op::Put), m.count(Op::Get), m.readbacks), (2, 1, 1));
    let current = block_on(&time, blob.head(&k("m"), FG)).unwrap();
    assert_eq!(current.version, tag);
}

#[test]
fn a_lost_cas_is_recognised_and_a_rivals_write_is_not() {
    let (time, store, blob) = scripted(&[Step::Pass, Step::Lose]);
    let v1 = block_on(&time, blob.put(&k("m"), Bytes::from_static(b"v1"), FG)).unwrap();
    let v2 = block_on(
        &time,
        blob.put_if_match(&k("m"), Bytes::from_static(b"v2"), v1.clone(), FG),
    );
    assert!(v2.is_ok(), "{v2:?}");
    // A rival's write between our lost attempt and the retry: the read-back sees other bytes,
    // which cannot tell a rival that beat us from one that overwrote our landed write.
    let (time, store2, blob) = scripted(&[Step::Lose]);
    let base = store2.poke(&k("m"), Bytes::from_static(b"v1"));
    let rival = store2.clone();
    let out = block_on(&time, async {
        let key = k("m");
        let cas = blob.put_if_match(&key, Bytes::from_static(b"mine"), base, FG);
        let rival = async {
            rival.poke(&k("m"), Bytes::from_static(b"theirs"));
        };
        futures_util::future::join(cas, rival).await.0
    });
    assert_eq!(out, Err(BlobError::Ambiguous));
    assert_eq!(store2.peek(&k("m")).as_deref(), Some(&b"theirs"[..]));
    drop(store);
}

#[test]
fn retries_running_out_after_an_ambiguous_attempt_leave_a_conditional_write_unknown() {
    let timeouts = [const { Step::Fail(BlobError::Timeout) }; 4];
    let (time, _, blob) = scripted(&timeouts);
    let out = block_on(
        &time,
        blob.put_if_absent(&k("u"), Bytes::from_static(b"x"), FG),
    );
    assert_eq!(out, Err(BlobError::Ambiguous));
    // An overwrite has no outcome to lose: running out is plain exhaustion.
    let (time, _, blob) = scripted(&timeouts);
    let out = block_on(&time, blob.put(&k("u"), Bytes::from_static(b"x"), FG));
    assert_eq!(out, Err(BlobError::Exhausted(Box::new(BlobError::Timeout))));
    // Running out on 503 alone, which never runs the write, is not ambiguous either.
    let slow = [const { Step::Fail(BlobError::SlowDown) }; 4];
    let (time, _, blob) = scripted(&slow);
    let out = block_on(
        &time,
        blob.put_if_absent(&k("u"), Bytes::from_static(b"x"), FG),
    );
    assert_eq!(
        out,
        Err(BlobError::Exhausted(Box::new(BlobError::SlowDown)))
    );
}

#[test]
fn no_failure_after_an_ambiguous_attempt_is_reported_as_definite() {
    // The lost PUT landed; the retry is refused by the budget before it runs.
    let mut settings = BlobSettings::default();
    settings.budget.put = ClassLimits {
        peak_per_s: 1.0,
        sustained_per_s: 0.01,
    };
    settings.budget.foreground_max_wait = Duration::from_millis(100);
    let (time, store, blob) = scripted_with(&[Step::Lose], settings);
    let out = block_on(
        &time,
        blob.put_if_absent(&k("m"), Bytes::from_static(b"mine"), FG),
    );
    assert_eq!(out, Err(BlobError::Ambiguous));
    assert!(store.peek(&k("m")).is_some(), "it did land");
    // The lost PUT landed, the retry meets 412, and every read-back GET fails.
    let mut steps = vec![Step::Lose, Step::Pass];
    steps.extend([const { Step::Fail(BlobError::Timeout) }; 8]);
    let (time, _, blob) = scripted(&steps);
    let out = block_on(
        &time,
        blob.put_if_absent(&k("m"), Bytes::from_static(b"mine"), FG),
    );
    assert_eq!(out, Err(BlobError::Ambiguous));
    assert_eq!(blob.meter().readbacks, 1);
    // A final error on a retry after an ambiguous attempt.
    let (time, _, blob) = scripted(&[
        Step::Fail(BlobError::Timeout),
        Step::Fail(BlobError::Refused("403".into())),
    ]);
    let out = block_on(
        &time,
        blob.put_if_absent(&k("n"), Bytes::from_static(b"mine"), FG),
    );
    assert_eq!(out, Err(BlobError::Ambiguous));
}

#[test]
fn a_conflict_is_retried_never_taken_as_success() {
    let (time, store, blob) = scripted(&[Step::Fail(BlobError::Conflict)]);
    let tag = block_on(
        &time,
        blob.put_if_absent(&k("c"), Bytes::from_static(b"x"), FG),
    );
    assert!(tag.is_ok());
    assert_eq!(blob.meter().count(Op::Put), 2);
    assert_eq!(
        blob.meter().readbacks,
        0,
        "a 409 is not ambiguous: the write did not run"
    );
    assert!(store.peek(&k("c")).is_some());
    // A 409 then a 412 means another writer won: refused, no read-back.
    let (time, store, blob) = scripted(&[Step::Fail(BlobError::Conflict)]);
    store.poke(&k("c"), Bytes::from_static(b"theirs"));
    let out = block_on(
        &time,
        blob.put_if_absent(&k("c"), Bytes::from_static(b"x"), FG),
    );
    assert_eq!(out, Err(BlobError::PreconditionFailed));
}

#[test]
fn a_slow_attempt_times_out() {
    let (time, store, blob) = setup(BlobSettings {
        hedge: None,
        ..BlobSettings::default()
    });
    store.poke(&k("a"), Bytes::from_static(b"abc"));
    store.set_faults(Faults {
        latency: Duration::from_secs(30),
        ..Faults::NONE
    });
    let out = block_on(&time, blob.head(&k("a"), FG));
    assert_eq!(out, Err(BlobError::Exhausted(Box::new(BlobError::Timeout))));
    let secs = time.now().as_nanos() / 1_000_000_000;
    // Four 2 s timeouts and three backoffs of at most 50, 100 and 200 ms.
    assert!((8..=9).contains(&secs), "{secs}");
    // A timed-out write is ambiguous; the fake applied it after the client gave up.
    store.set_faults(Faults::NONE);
}

/// GET latency percentiles over `n` reads with a 2% slow tail, hedging on or off.
fn tail(hedge: Option<HedgeSettings>, n: usize) -> (Duration, MeterSnapshot, u64) {
    let (time, store, blob) = setup(BlobSettings {
        hedge,
        ..BlobSettings::default()
    });
    store.poke(&k("a"), Bytes::from(vec![7u8; 32 << 10]));
    store.set_faults(Faults {
        latency: Duration::from_millis(20),
        slow: 0.02,
        slow_factor: 25,
        ..Faults::NONE
    });
    let mut lat = block_on(&time, async {
        let mut lat = Vec::with_capacity(n);
        for _ in 0..n {
            let start = time.now();
            blob.get(&k("a"), ByteRange::span(0, 32 << 10).unwrap(), FG)
                .await
                .unwrap();
            lat.push(time.now().since(start));
        }
        lat
    });
    lat.sort();
    (lat[n * 99 / 100], blob.meter(), store.served(Op::Get))
}

#[test]
fn hedging_cuts_the_tail_within_its_share() {
    let n = 2000;
    let (p99_off, m_off, _) = tail(None, n);
    let (p99_on, m_on, served) = tail(Some(HedgeSettings::default()), n);
    assert_eq!(
        p99_off,
        Duration::from_millis(500),
        "the slow 2% sets the unhedged p99"
    );
    assert!(p99_on <= Duration::from_millis(60), "hedged p99 {p99_on:?}");
    assert_eq!(m_off.hedges, 0);
    assert!(
        m_on.hedges > 0 && m_on.hedges <= (n as u64) / 20 + 1,
        "{} hedges",
        m_on.hedges
    );
    assert!(m_on.hedge_wins > 0 && m_on.hedge_wins <= m_on.hedges);
    assert_eq!(
        m_on.count(Op::Get),
        n as u64 + m_on.hedges,
        "every hedge is a metered GET"
    );
    assert_eq!(served, m_on.count(Op::Get));
}

#[test]
fn the_budget_refuses_foreground_work_past_its_wait() {
    let mut settings = BlobSettings::default();
    settings.budget.put = ClassLimits {
        peak_per_s: 1.0,
        sustained_per_s: 0.01,
    };
    settings.budget.foreground_max_wait = Duration::from_millis(100);
    let (time, _store, blob) = setup(settings);
    block_on(&time, blob.put(&k("a"), Bytes::from_static(b"1"), FG)).unwrap();
    let out = block_on(&time, blob.put(&k("b"), Bytes::from_static(b"2"), FG));
    assert_eq!(out, Err(BlobError::BudgetExhausted));
    assert_eq!(
        blob.meter().count(Op::Put),
        1,
        "a refused request never reaches the store"
    );
}

#[test]
fn list_delete_and_head_go_through_the_client() {
    let (time, store, blob) = setup(BlobSettings::default());
    store.poke(&k("d/1"), Bytes::from_static(b"x"));
    store.poke(&k("d/2"), Bytes::from_static(b"yy"));
    // LIST: test of the client's list call.
    let page = block_on(&time, blob.list("d/", None, Priority::Background)).unwrap();
    assert_eq!(page.keys, [k("d/1"), k("d/2")]);
    assert_eq!(block_on(&time, blob.head(&k("d/2"), FG)).unwrap().len, 2);
    block_on(&time, blob.delete(&k("d/1"), Priority::Background)).unwrap();
    assert_eq!(store.peek(&k("d/1")), None);
    let m = blob.meter();
    assert_eq!(
        (m.count(Op::List), m.count(Op::Delete), m.count(Op::Head)),
        (1, 1, 1)
    );
    assert!(Arc::ptr_eq(blob.timer(), blob.timer()));
}

#[test]
fn the_fake_through_the_client_passes_conformance() {
    let (time, store, _) = setup(BlobSettings::default());
    for (name, outcome) in block_on(&time, crate::conformance::run(&store, "c")) {
        assert_eq!(outcome, Ok(()), "{name}");
    }
}
