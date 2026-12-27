//! Rows written in whole sheets (`Engine::write_sheet`, OQ-109) leave what the same rows leave one by
//! one, in their transaction, for others, and at each follower that has them from the log.

mod common;

use std::collections::BTreeMap;
use std::ops::Bound::{Excluded, Included, Unbounded};
use std::ops::ControlFlow::Continue;
use std::sync::Arc;

use common::{H, NO_FILES};
use pscale_clock::Timestamp;
use pscale_sim::Entropy;
use pscale_txn::Isolation::{ReadCommitted, RepeatableRead, Serializable};
use pscale_txn::{
    Added, BeginOptions, Commit, CommitLog, CommitRecord, Engine, Laid, Looked, RecordError,
    Settings, Sheet, SheetWriter, Step, TxnError, TxnId,
};

/// A key of one of a few tables.
fn key(table: u64, row: u64) -> Vec<u8> {
    format!("database:table:{table}{row:05}").into_bytes()
}

fn sheet(rows: &[(Vec<u8>, Vec<u8>)]) -> Arc<Sheet> {
    let mut w = SheetWriter::default();
    for (key, value) in rows {
        assert_eq!(w.push(key, value), Added::Yes);
    }
    Arc::new(w.take().unwrap())
}

fn rows(table: u64, rows: impl Iterator<Item = u64>, value: &str) -> Vec<(Vec<u8>, Vec<u8>)> {
    let row = |r| (key(table, r), format!("{value}{r}").into_bytes());
    rows.map(row).collect()
}

/// Writes a sheet as its caller does: the first row that was there, and whether it went in whole.
fn write(e: &mut Engine, t: TxnId, s: &Arc<Sheet>) -> (Option<usize>, bool) {
    // Looked at a few rows at a time, as others get their turns between.
    let (mut looked, most) = (Looked::default(), 1 + s.len() % 100);
    let laid = std::iter::repeat_with(|| e.write_sheet_in(t, s, (&mut looked, most)).unwrap());
    let laid = laid.take(s.len() + 1).flatten().next();
    match laid.expect("it ends") {
        Laid::Whole => (None, true),
        Laid::There(i) => (Some(i), false),
        Laid::Apart => {
            let mut rows = s.rows(0, s.len());
            let there = rows.position(|(k, v)| !e.write_fresh(t, k, v).unwrap());
            (there, false)
        }
    }
}

type Own = BTreeMap<Vec<u8>, Option<Vec<u8>>>;

/// Tables that are filled, written again, read, undone and committed, against a map of what is there.
#[test]
fn they_are_as_rows_one_by_one() {
    let (mut whole, mut apart, mut there, mut undone) = (0, 0, 0, 0);
    for seed in 0..250 {
        let mut r = Entropy::new(seed);
        let iso = [ReadCommitted, RepeatableRead, Serializable][r.below(5).min(2) as usize];
        let iso = if seed % 2 == 0 { ReadCommitted } else { iso };
        let mut h = H::hermitage();
        let other = key(7, 7);
        h.setup(&[(&other, b"0")]);
        // Each is in the memory of the last one's too.
        let mut all: Own = [(b"1", b"10"), (b"2", b"20")]
            .map(|(k, v)| (k.to_vec(), Some(v.to_vec())))
            .into();
        all.insert(other, Some(b"0".to_vec()));
        for txn in 0..2 {
            let t = h.begin(iso);
            let (mut own, mut marks) = (all.clone(), Vec::new());
            // Tables of its own: nobody else may have written there.
            let table = |r: &mut Entropy| 2 * r.below(3) + txn;
            for step in 0..r.below(25) {
                let (of, from) = (table(&mut r), r.below(2_000));
                let one = key(of, from);
                match r.below(14) {
                    0..5 => {
                        let (n, by) = (1 + r.below(300), 1 + r.below(3));
                        let new = rows(of, (0..n).map(|i| from + i * by), &format!("s{step}."));
                        let is_there = |k: &Vec<u8>| own.get(k).is_some_and(Option::is_some);
                        let want = new.iter().position(|(k, _)| is_there(k));
                        let (got, in_one) = write(&mut h.e, t, &sheet(&new));
                        assert_eq!(got, want, "seed {seed} step {step}");
                        // Those before it are written if they went one by one, and only then.
                        let to = want.unwrap_or(new.len());
                        whole += usize::from(in_one);
                        there += usize::from(want.is_some());
                        apart += usize::from(!in_one && want.is_none());
                        if want.is_none() {
                            own.extend(new.into_iter().take(to).map(|(k, v)| (k, Some(v))));
                        } else {
                            for (k, _) in &new[..to] {
                                let v = h.read(t, k).map(String::into_bytes);
                                if v.is_some() {
                                    own.insert(k.clone(), v);
                                }
                            }
                        }
                    }
                    5 | 6 => {
                        let v = (r.below(3) > 0).then(|| format!("w{step}").into_bytes());
                        let done = h.try_write(t, &one, v.as_deref());
                        assert_eq!(done, Ok(Step::Done(())));
                        own.insert(one, v);
                    }
                    7 => {
                        let v = format!("f{step}").into_bytes();
                        let new = h.e.write_fresh(t, &one, &v).unwrap();
                        assert_eq!(new, !own.get(&one).is_some_and(Option::is_some));
                        if new {
                            own.insert(one, Some(v));
                        }
                    }
                    8 => {
                        let v = h.read(t, &one).map(String::into_bytes);
                        assert_eq!(v, own.get(&one).cloned().flatten(), "seed {seed}");
                    }
                    9..12 => {
                        let end = key(of, from + r.below(500));
                        let range = match r.below(3) {
                            0 => (Included(&one[..]), Excluded(&end[..])),
                            1 => (Excluded(&one[..]), Included(&end[..])),
                            _ => (Unbounded, Included(&end[..])),
                        };
                        let mut got = Vec::new();
                        let done = h.e.scan(t, range.0, range.1, |k, v| {
                            got.push((k.to_vec(), v.to_vec()));
                            Continue(())
                        });
                        match done.unwrap() {
                            Step::Done(m) => m.has().expect(NO_FILES),
                            Step::Wait(w) => panic!("waits for {w}"),
                        };
                        let want = own.range::<[u8], _>(range);
                        let want = want.filter_map(|(k, v)| Some((k.clone(), v.clone()?)));
                        assert!(got.into_iter().eq(want), "seed {seed} step {step}");
                    }
                    12 => marks.push((h.e.savepoint(t).unwrap(), own.clone())),
                    _ if marks.is_empty() => {}
                    _ => {
                        marks.truncate(1 + r.below(marks.len() as u64) as usize);
                        let (mark, before) = marks.last().unwrap();
                        h.e.rollback_to(t, *mark).unwrap();
                        own.clone_from(before);
                        undone += 1;
                    }
                }
            }
            if r.below(5) == 0 {
                h.e.rollback(t).unwrap();
            } else {
                // The followers have the same then: the harness looks.
                h.commit(t);
                all = own;
            }
            let t = h.begin(iso);
            let Ok(Step::Done(got)) = h.scan(t) else {
                panic!("seed {seed}: nobody writes");
            };
            let got = got.into_iter().map(|(k, v)| (k.into(), v.into()));
            let want = all.iter();
            let want = want.filter_map(|(k, v)| Some((k.clone(), v.clone()?)));
            assert!(got.eq(want), "seed {seed}");
            h.commit(t);
        }
    }
    assert!(whole > 400 && apart > 100, "{whole} and {apart}");
    assert!(there > 40 && undone > 40, "{there} and {undone}");
}

#[test]
fn who_reads_waits_for_a_commit_on_its_way() {
    for iso in common::LEVELS {
        let mut h = H::hermitage();
        let w = h.begin(ReadCommitted);
        let new = rows(1, (0..100).map(|i| 2 * i), "v");
        assert_eq!(write(&mut h.e, w, &sheet(&new)), (None, true));
        let before = h.begin(iso);
        assert_eq!(h.read(before, &key(1, 4)), None);
        assert!(matches!(h.e.commit(w, &mut h.log), Ok(Commit::Pending(_))));
        let t = h.begin(iso);
        assert_eq!(h.try_read(t, &key(1, 4)), Ok(Step::Wait(w)));
        assert_eq!(h.scan(t), Ok(Step::Wait(w)));
        for k in [key(1, 5), key(1, 199), key(2, 4), key(0, 4)] {
            assert_eq!(h.try_read(t, &k), Ok(Step::Done(None)));
        }
        let mut within = |a: u64, b: u64| {
            let (a, b) = (key(1, a), key(1, b));
            h.e.scan(t, Excluded(&a), Excluded(&b), |_, _| Continue(()))
        };
        assert!(matches!(within(4, 6), Ok(Step::Done(_))));
        assert!(matches!(within(4, 7), Ok(Step::Wait(by)) if by == w));
        h.e.on_durable(w);
        assert_eq!(h.read(t, &key(1, 4)).as_deref(), Some("v4"));
    }
}

/// A sheet goes in whole only where nobody could tell it from rows: else each goes by itself.
#[test]
fn what_is_known_of_a_key_is_not_passed_over() {
    let mut h = H::hermitage();
    let new = rows(1, 0..64, "v");
    // Somebody waits to write one of the keys, or holds its place.
    let (t, u) = (h.begin(ReadCommitted), h.begin(ReadCommitted));
    h.write(u, &key(1, 63), b"u");
    assert_eq!(h.e.write_sheet(t, &sheet(&new)), Ok(Laid::Apart));
    assert_eq!(
        h.e.write_sheet(t, &sheet(&new[..63])),
        Ok(Laid::Apart),
        "too few"
    );
    h.e.rollback(u).unwrap();
    assert_eq!(h.e.write_sheet(t, &sheet(&new)), Ok(Laid::Whole));
    assert_eq!(h.e.write_sheet(t, &sheet(&new)), Ok(Laid::There(0)));
    assert_eq!(write(&mut h.e, t, &sheet(&new[63..])), (Some(0), false));
    // A key that is about a whole table, and rows of two of them.
    let mut long = rows(2, 0..64, "v");
    long.insert(0, (key(2, 0)[..16].to_vec(), b"v".to_vec()));
    assert_eq!(h.e.write_sheet(t, &sheet(&long)), Ok(Laid::Apart));
    let two = [rows(3, 0..64, "v"), rows(4, 0..64, "v")].concat();
    assert_eq!(h.e.write_sheet(t, &sheet(&two)), Ok(Laid::Apart));
    // SERIALIZABLE keeps account of each row.
    let s = h.begin(Serializable);
    assert_eq!(
        h.e.write_sheet(s, &sheet(&rows(5, 0..64, "v"))),
        Ok(Laid::Apart)
    );
    let mut opts = BeginOptions::new(ReadCommitted);
    opts.read_only = true;
    let r = h.begin_opts(opts);
    let refused = h.e.write_sheet(r, &sheet(&rows(6, 0..64, "v")));
    assert_eq!(refused, Err(TxnError::ReadOnlyTransaction));
}

#[test]
fn they_are_charged_like_others() {
    let mut h = H::with(Settings {
        max_write_bytes: 64 * (32 + 21 + 3) + 10,
        ..Default::default()
    });
    let t = h.begin(ReadCommitted);
    let mark = h.e.savepoint(t).unwrap();
    // 32 bytes more than its key and its value each.
    let new = |table| sheet(&rows(table, 10..74, "v"));
    assert_eq!(h.e.write_sheet(t, &new(1)), Ok(Laid::Whole));
    h.e.rollback_to(t, mark).unwrap();
    assert_eq!(h.e.write_sheet(t, &new(1)), Ok(Laid::Whole));
    let e = h.e.write_sheet(t, &new(2));
    assert_eq!(e, Err(TxnError::WriteSetTooLarge));
    let t = h.begin(ReadCommitted);
    let mut big = rows(3, 0..64, "v");
    big[5].1 = vec![0; (1 << 20) + 1];
    let mut w = SheetWriter::default();
    assert_eq!(w.push(&big[5].0, &big[5].1), Added::Yes);
    let big = Arc::new(w.take().unwrap());
    assert_eq!(
        h.e.write_sheet(t, &big),
        Ok(Laid::Apart),
        "each says what is wrong with it"
    );
    // One key that is too long among many rows.
    let mut long = rows(3, 0..64, "v");
    long[63].0.resize((8 << 10) + 1, b'9');
    assert_eq!(h.e.write_sheet(t, &sheet(&long)), Ok(Laid::Apart));
    h.e.rollback(t).unwrap();
    // Committed, they take the memory that they have there.
    let mut h = H::hermitage();
    for table in 1..4 {
        let t = h.begin(ReadCommitted);
        assert_eq!(h.e.write_sheet(t, &new(table)), Ok(Laid::Whole));
        h.commit(t);
        assert_eq!(h.e.memory_bytes(), h.e.memory().bytes());
    }
}

#[derive(Default)]
struct Log(Vec<CommitRecord>);

impl CommitLog for Log {
    fn append(&mut self, record: &CommitRecord) {
        self.0.push(record.clone());
    }
}

type Versions = Vec<(Vec<u8>, Timestamp, Option<Vec<u8>>)>;

fn versions(e: &Engine) -> Versions {
    let m = e.memory();
    let mut all = Vec::new();
    for e in m.scan_versions(Unbounded, Unbounded, Timestamp::ZERO) {
        let mut before = Timestamp::ZERO;
        while let Some(ts) = m.first_after(e.key, before) {
            let v = m.get(e.key, ts).unwrap();
            all.push((e.key.to_vec(), ts, v.value.map(<[u8]>::to_vec)));
            before = ts;
        }
    }
    all
}

/// The record is in the format of any other, and whoever replays them has the same rows,
/// once however often, and whatever lies between the rising ones.
#[test]
fn a_record_is_replayed_as_its_rows() {
    for seed in 0..200 {
        let mut r = Entropy::new(seed);
        let mut log = Log::default();
        let mut e = Engine::new(Settings::default(), Timestamp::ZERO);
        for txn in 0..3 {
            let t = e.begin(BeginOptions::new(ReadCommitted));
            for table in 0..r.below(4) {
                let n = 1 + r.below(200);
                let from = r.below(300);
                let new = rows(table, from..from + n, &format!("t{txn}."));
                // What an earlier one committed there is only written over by ordinary writes.
                if txn == 0 && r.below(4) > 0 {
                    write(&mut e, t, &sheet(&new));
                } else {
                    for (k, v) in &new {
                        let v = (r.below(50) > 0).then_some(&v[..]);
                        assert_eq!(e.write(t, k, v, false), Ok(Step::Done(())));
                    }
                }
            }
            if let Ok(Commit::Pending(_)) = e.commit(t, &mut log) {
                e.on_durable(t);
            }
        }
        let new = || Engine::new(Settings::default(), Timestamp::ZERO);
        let (mut whole, mut bytes, mut again) = (new(), new(), new());
        for record in &log.0 {
            whole.replay(record).unwrap();
            let mut b = Vec::new();
            record.encode_into(&mut b);
            assert_eq!(b.len(), record.encoded_len());
            assert_eq!(bytes.replay_encoded(&b), Ok(record.commit_ts));
            for _ in 0..2 {
                assert_eq!(again.replay_encoded(&b), Ok(record.commit_ts));
                again.replay(record).unwrap();
            }
            for cut in [b.len() - 1, b.len() / 2] {
                let refused = again.replay_encoded(&b[..cut]);
                assert_eq!(refused, Err(RecordError::Malformed));
            }
        }
        let want = versions(&e);
        for (e, how) in [
            (&whole, "a record"),
            (&bytes, "its bytes"),
            (&again, "both twice"),
        ] {
            assert!(versions(e) == want, "seed {seed}: from {how}");
        }
    }
}
