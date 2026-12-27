//! The commit record's bytes in the log, and replaying them (the txlog part's AC-18).

use pscale_clock::Timestamp;
use pscale_txn::{CommitRecord, Engine, Memory, RecordError, Settings};

fn record() -> CommitRecord {
    CommitRecord {
        txn: 7,
        commit_ts: Timestamp::from_u64(1 << 20),
        writes: vec![
            (Box::from(&b"a"[..]), Some(Box::from(&b"one"[..]))),
            (Box::from(&b"b"[..]), None),
            (Box::from(&b""[..]), Some(Box::from(&b""[..]))),
        ],
        filled: Default::default(),
    }
}

#[test]
fn a_record_round_trips_through_its_bytes_and_replays() {
    let r = record();
    let mut out = vec![0xEE];
    r.encode_into(&mut out);
    assert_eq!(out.len(), 1 + r.encoded_len());
    let mut e = Engine::new(Settings::default(), Timestamp::ZERO);
    assert_eq!(e.replay_encoded(&out[1..]), Ok(r.commit_ts));
    assert_eq!(
        e.memory().get(b"a", r.commit_ts).unwrap().value,
        Some(&b"one"[..])
    );
    assert_eq!(e.memory().get(b"b", r.commit_ts).unwrap().value, None);
    assert_eq!(
        e.memory().get(b"", r.commit_ts).unwrap().value,
        Some(&b""[..])
    );
    assert_eq!(e.memory().versions(), 3);
    // The same record again is a repeat, accepted and not applied twice.
    assert_eq!(e.replay_encoded(&out[1..]), Ok(r.commit_ts));
    assert_eq!(e.memory().versions(), 3);
}

#[test]
fn a_damaged_record_is_refused_whole() {
    let mut out = Vec::new();
    record().encode_into(&mut out);
    let mut e = Engine::new(Settings::default(), Timestamp::ZERO);
    for cut in 0..out.len() {
        assert_eq!(
            e.replay_encoded(&out[..cut]),
            Err(RecordError::Malformed),
            "cut {cut}"
        );
    }
    let mut long = out.clone();
    long.push(0);
    assert_eq!(e.replay_encoded(&long), Err(RecordError::Malformed));
    assert_eq!(
        e.memory().versions(),
        0,
        "nothing of a refused record applied"
    );
}

#[test]
fn an_older_version_than_the_newest_is_refused() {
    let mut e = Engine::new(Settings::default(), Timestamp::ZERO);
    let mut newer = Vec::new();
    let mut r = record();
    r.commit_ts = Timestamp::from_u64(2 << 20);
    r.encode_into(&mut newer);
    e.replay_encoded(&newer).unwrap();
    let mut older = Vec::new();
    record().encode_into(&mut older);
    let err = e.replay_encoded(&older).unwrap_err();
    assert!(matches!(err, RecordError::OutOfOrder(_)));
    assert!(
        err.to_string().starts_with("commit record out of order: "),
        "{err}"
    );
    assert_eq!(
        RecordError::Malformed.to_string(),
        "malformed commit record"
    );
}

struct Logged(Vec<CommitRecord>);

impl pscale_txn::CommitLog for Logged {
    fn append(&mut self, record: &CommitRecord) {
        self.0.push(record.clone());
    }
}

#[test]
fn stepping_down_ends_every_transaction_and_keeps_the_memtable() {
    use pscale_txn::{BeginOptions, Isolation, Step};
    let mut e = Engine::new(Settings::default(), Timestamp::ZERO);
    let mut log = Logged(Vec::new());
    let opts = BeginOptions::new(Isolation::Serializable);
    let seed = e.begin(opts);
    e.write(seed, b"k", Some(b"0"), false).unwrap();
    e.commit(seed, &mut log).unwrap();
    e.on_durable(seed);
    // One committing, one holding a row lock.
    let a = e.begin(opts);
    e.write(a, b"a", Some(b"1"), false).unwrap();
    e.commit(a, &mut log).unwrap();
    let b = e.begin(opts);
    assert_eq!(e.write(b, b"k", Some(b"2"), false), Ok(Step::Done(())));
    assert_eq!(e.open(), 2);
    assert_eq!(
        e.step_down(),
        vec![a],
        "only a committing one has an unknown outcome"
    );
    assert_eq!(e.open(), 0);
    assert_eq!(e.ssi_tracked(), 0);
    assert!(
        !e.on_durable(a),
        "the old engine's commit is no longer known"
    );
    assert!(
        e.memory().latest(b"a").is_none(),
        "a's record arrives by replay"
    );
    // The memtable is kept, the lock released: a new transaction writes the row at once.
    let c = e.begin(opts);
    assert_eq!(
        e.read(c, b"k").unwrap().done(),
        Some(Memory::Has(Some(&b"0"[..])))
    );
    assert_eq!(e.write(c, b"k", Some(b"3"), false), Ok(Step::Done(())));
    assert!(c > b, "ids are never reused");
    // a's record replays below c's commit.
    let mut bytes = Vec::new();
    log.0[1].encode_into(&mut bytes);
    e.replay_encoded(&bytes).unwrap();
    assert!(
        matches!(e.commit(c, &mut log), Ok(pscale_txn::Commit::Pending(ts)) if ts > log.0[1].commit_ts)
    );
}

#[test]
fn a_commit_the_log_will_never_hold_ends_as_if_never_committed() {
    use pscale_txn::{BeginOptions, Isolation, Step};
    let mut e = Engine::new(Settings::default(), Timestamp::ZERO);
    let mut log = Logged(Vec::new());
    let opts = BeginOptions::new(Isolation::ReadCommitted);
    let a = e.begin(opts);
    e.write(a, b"k", Some(b"1"), false).unwrap();
    e.commit(a, &mut log).unwrap();
    // A reader at a's commit waits for it; a writer of k waits for its lock.
    let r = e.begin(opts);
    assert!(matches!(e.read(r, b"k"), Ok(Step::Wait(w)) if w == a));
    let w = e.begin(opts);
    assert!(matches!(
        e.write(w, b"k", Some(b"2"), false),
        Ok(Step::Wait(_))
    ));
    let active = e.begin(opts);
    assert!(!e.abort_committing(active), "not committing");
    assert!(!e.abort_committing(999), "unknown");
    assert!(e.abort_committing(a));
    assert!(!e.abort_committing(a), "once");
    let mut woken = e.take_woken();
    woken.sort_unstable();
    assert_eq!(woken, vec![r, w]);
    assert_eq!(
        e.read(r, b"k").unwrap().done(),
        Some(Memory::Has(None)),
        "never committed"
    );
    assert_eq!(e.write(w, b"k", Some(b"2"), false), Ok(Step::Done(())));
    e.on_durable(a);
    assert!(e.memory().latest(b"k").is_none(), "nothing of a applies");
}
