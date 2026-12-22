//! The records of a transaction over several groups (decision OQ-65): each group's prepare, and
//! its outcome. Both begin with a `u64` of all ones, which no commit record does: that is
//! `Timestamp::MAX`, never a commit's. Then a kind byte and the fields, big-endian.

use pscale_clock::Timestamp;

use super::{len32, take, take_u32};
use crate::{LockMode, TxnId, Write};

/// The most groups one transaction may prepare in.
pub const MAX_GROUPS: usize = 64;

const PREPARE: u8 = 1;
const OUTCOME: u8 = 2;
/// The length of a value that is none: a delete, or a row that has no new key.
const NONE: u32 = u32::MAX;

/// The name of a transaction's part in one group: the leader that opened it, by its term, and its
/// id there. No two are ever the same, and no later leader can open one of an earlier one's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Branch {
    /// The group.
    pub group: u64,
    /// The term its leader opened it in.
    pub term: u64,
    /// The transaction's id on that leader.
    pub id: TxnId,
}

/// A row that left its key: the key, and its new one, none if it was deleted before another row
/// took the key.
pub type MovedRow = (Box<[u8]>, Option<Box<[u8]>>);

/// All a group needs to finish its part of a transaction whatever becomes of its leader.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prepare {
    /// This part.
    pub branch: Branch,
    /// The part in the group that decides; the same as `branch` in that one.
    pub decider: Branch,
    /// In the deciding group every other part, else empty.
    pub others: Vec<Branch>,
    /// The transaction commits at this timestamp or above.
    pub ts: Timestamp,
    /// The final write per key, in key order; `None` deletes.
    pub writes: Vec<Write>,
    /// Every key it holds a lock on, written or not, in key order.
    pub locks: Vec<(Box<[u8]>, LockMode)>,
    /// Its moved rows, in the order they moved.
    pub moves: Vec<MovedRow>,
}

/// What became of a prepared transaction, as one group logs it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    /// The group's part.
    pub branch: Branch,
    /// The database its prepare was logged under.
    pub db: u64,
    /// The log index of its prepare.
    pub prepared_at: u64,
    /// The commit timestamp; none if it aborted.
    pub commit_ts: Option<Timestamp>,
    /// In the deciding group the other parts, which may still ask; else empty.
    pub others: Vec<Branch>,
    /// Every other part has logged each outcome this group logged below this index.
    pub keep_from: u64,
}

fn mode_byte(mode: Option<LockMode>) -> u8 {
    match mode {
        None => 0,
        Some(LockMode::KeyShare) => 1,
        Some(LockMode::Share) => 2,
        Some(LockMode::NoKeyUpdate) => 3,
        Some(LockMode::Update) => 4,
    }
}

fn mode_of(byte: u8) -> Option<Option<LockMode>> {
    Some(match byte {
        0 => None,
        1 => Some(LockMode::KeyShare),
        2 => Some(LockMode::Share),
        3 => Some(LockMode::NoKeyUpdate),
        4 => Some(LockMode::Update),
        _ => return None,
    })
}

fn put_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_be_bytes());
}

fn put_len(out: &mut Vec<u8>, n: usize) {
    out.extend_from_slice(&len32(n).to_be_bytes());
}

fn put_bytes(out: &mut Vec<u8>, b: &[u8]) {
    put_len(out, b.len());
    out.extend_from_slice(b);
}

fn put_optional(out: &mut Vec<u8>, b: Option<&[u8]>) {
    match b {
        Some(b) => put_bytes(out, b),
        None => out.extend_from_slice(&NONE.to_be_bytes()),
    }
}

fn put_branch(out: &mut Vec<u8>, b: &Branch) {
    for v in [b.group, b.term, b.id] {
        put_u64(out, v);
    }
}

fn put_branches(out: &mut Vec<u8>, all: &[Branch]) {
    debug_assert!(all.len() < MAX_GROUPS);
    out.push(all.len() as u8);
    all.iter().for_each(|b| put_branch(out, b));
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn byte(&mut self) -> Option<u8> {
        let (&b, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(b)
    }

    fn u64(&mut self) -> Option<u64> {
        let (head, rest) = self.0.split_first_chunk::<8>()?;
        self.0 = rest;
        Some(u64::from_be_bytes(*head))
    }

    fn len(&mut self) -> Option<u32> {
        take_u32(&mut self.0)
    }

    fn bytes(&mut self) -> Option<Box<[u8]>> {
        let n = self.len()? as usize;
        take(&mut self.0, n).map(Box::from)
    }

    fn optional(&mut self) -> Option<Option<Box<[u8]>>> {
        match self.len()? {
            NONE => Some(None),
            n => take(&mut self.0, n as usize).map(|b| Some(Box::from(b))),
        }
    }

    fn branch(&mut self) -> Option<Branch> {
        Some(Branch {
            group: self.u64()?,
            term: self.u64()?,
            id: self.u64()?,
        })
    }

    fn branches(&mut self) -> Option<Vec<Branch>> {
        let n = usize::from(self.byte()?);
        (n < MAX_GROUPS).then(|| (0..n).map(|_| self.branch()).collect())?
    }

    fn end<T>(self, v: T) -> Option<T> {
        self.0.is_empty().then_some(v)
    }
}

/// What follows the mark and the kind of a record of `kind`; none if it is another's.
fn body(bytes: &[u8], kind: u8) -> Option<Reader<'_>> {
    let mut r = Reader(bytes);
    (r.u64()? == u64::MAX && r.byte()? == kind).then_some(r)
}

/// Whether `bytes` is not a commit record but one of these.
pub(crate) fn is_marked(bytes: &[u8]) -> bool {
    bytes.starts_with(&u64::MAX.to_be_bytes())
}

/// Whether the keys of `list` grow, `key` the next.
fn grows<T>(list: &[(Box<[u8]>, T)], key: &[u8]) -> bool {
    list.last().is_none_or(|(last, _)| **last < *key)
}

impl Prepare {
    /// A key it wrote or locked, which says whose database it is of.
    pub fn first_key(&self) -> Option<&[u8]> {
        let written = self.writes.first().map(|(k, _)| &**k);
        written.or(self.locks.first().map(|(k, _)| &**k))
    }

    /// Appends the record's log bytes to `out`. A lock on a written key costs a byte: its key is
    /// in the write.
    pub fn encode_into(&self, out: &mut Vec<u8>) {
        put_u64(out, u64::MAX);
        out.push(PREPARE);
        put_u64(out, self.ts.as_u64());
        put_branch(out, &self.branch);
        put_branch(out, &self.decider);
        put_branches(out, &self.others);
        put_len(out, self.moves.len());
        for (old, new) in &self.moves {
            put_bytes(out, old);
            put_optional(out, new.as_deref());
        }
        put_len(out, self.writes.len());
        for (key, value) in &self.writes {
            out.push(mode_byte(self.lock_of(key)));
            put_bytes(out, key);
            put_optional(out, value.as_deref());
        }
        let only = || self.locks.iter().filter(|(k, _)| !self.is_written(k));
        put_len(out, only().count());
        for (key, mode) in only() {
            out.push(mode_byte(Some(*mode)));
            put_bytes(out, key);
        }
    }

    fn lock_of(&self, key: &[u8]) -> Option<LockMode> {
        let at = self.locks.binary_search_by(|(k, _)| (**k).cmp(key)).ok()?;
        Some(self.locks[at].1)
    }

    fn is_written(&self, key: &[u8]) -> bool {
        let at = self.writes.binary_search_by(|(k, _)| (**k).cmp(key));
        at.is_ok()
    }

    /// Reads a record that is all of `bytes`; none if it is not a prepare.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = body(bytes, PREPARE)?;
        let ts = Timestamp::from_u64(r.u64()?);
        let (branch, decider, others) = (r.branch()?, r.branch()?, r.branches()?);
        let moves = (0..r.len()?)
            .map(|_| Some((r.bytes()?, r.optional()?)))
            .collect::<Option<_>>()?;
        let mut writes: Vec<Write> = Vec::new();
        let mut held: Vec<(Box<[u8]>, LockMode)> = Vec::new();
        for _ in 0..r.len()? {
            let mode = mode_of(r.byte()?)?;
            let key = r.bytes()?;
            if !grows(&writes, &key) {
                return None;
            }
            held.extend(mode.map(|m| (key.clone(), m)));
            writes.push((key, r.optional()?));
        }
        let mut only: Vec<(Box<[u8]>, LockMode)> = Vec::new();
        for _ in 0..r.len()? {
            let mode = mode_of(r.byte()?)??;
            let key = r.bytes()?;
            if !grows(&only, &key) || writes.binary_search_by(|(k, _)| k.cmp(&key)).is_ok() {
                return None;
            }
            only.push((key, mode));
        }
        held.extend(only);
        held.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        r.end(Prepare {
            branch,
            decider,
            others,
            ts,
            writes,
            locks: held,
            moves,
        })
    }
}

impl Outcome {
    /// Appends the record's log bytes to `out`.
    pub fn encode_into(&self, out: &mut Vec<u8>) {
        put_u64(out, u64::MAX);
        out.push(OUTCOME);
        put_branch(out, &self.branch);
        // Zero is no commit's timestamp.
        let ts = self.commit_ts.map_or(0, Timestamp::as_u64);
        for v in [self.db, self.prepared_at, ts, self.keep_from] {
            put_u64(out, v);
        }
        put_branches(out, &self.others);
    }

    /// Reads a record that is all of `bytes`; none if it is not an outcome.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = body(bytes, OUTCOME)?;
        let o = Outcome {
            branch: r.branch()?,
            db: r.u64()?,
            prepared_at: r.u64()?,
            commit_ts: Some(Timestamp::from_u64(r.u64()?)).filter(|t| *t != Timestamp::ZERO),
            keep_from: r.u64()?,
            others: r.branches()?,
        };
        r.end(o)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use proptest::prelude::*;

    use super::*;

    fn bytes() -> impl Strategy<Value = Box<[u8]>> {
        proptest::collection::vec(any::<u8>(), 0..6).prop_map(Vec::into_boxed_slice)
    }

    fn branch() -> impl Strategy<Value = Branch> {
        any::<(u64, u64, u64)>().prop_map(|(group, term, id)| Branch { group, term, id })
    }

    fn mode() -> impl Strategy<Value = LockMode> {
        use LockMode::{KeyShare, NoKeyUpdate, Share, Update};
        prop_oneof![Just(KeyShare), Just(Share), Just(NoKeyUpdate), Just(Update)]
    }

    /// Of each key: whether it is written, with what, and how it is locked.
    type Touched = (Option<Option<Box<[u8]>>>, Option<LockMode>);

    fn prepare() -> impl Strategy<Value = Prepare> {
        let write = proptest::option::of(proptest::option::of(bytes()));
        let touched = (write, proptest::option::of(mode()));
        let keys = proptest::collection::btree_map(bytes(), touched, 0..8);
        let others = proptest::collection::vec(branch(), 0..4);
        let moves = proptest::collection::vec((bytes(), proptest::option::of(bytes())), 0..4);
        let ts = any::<u64>().prop_map(Timestamp::from_u64);
        (branch(), branch(), others, ts, keys, moves).prop_map(
            |(branch, decider, others, ts, keys, moves)| {
                let keys: BTreeMap<Box<[u8]>, Touched> = keys;
                let writes = keys
                    .iter()
                    .filter_map(|(k, t)| Some((k.clone(), t.0.clone()?)));
                let locks = keys.iter().filter_map(|(k, t)| Some((k.clone(), t.1?)));
                Prepare {
                    branch,
                    decider,
                    others,
                    ts,
                    writes: writes.collect(),
                    locks: locks.collect(),
                    moves,
                }
            },
        )
    }

    fn outcome() -> impl Strategy<Value = Outcome> {
        let ts = proptest::option::of((1..=u64::MAX).prop_map(Timestamp::from_u64));
        let others = proptest::collection::vec(branch(), 0..4);
        (branch(), any::<[u64; 3]>(), ts, others).prop_map(|(branch, n, commit_ts, others)| {
            Outcome {
                branch,
                db: n[0],
                prepared_at: n[1],
                commit_ts,
                others,
                keep_from: n[2],
            }
        })
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(512))]

        /// AC-2.
        #[test]
        fn records_decode_to_what_was_encoded(p in prepare(), o in outcome()) {
            let (mut a, mut b) = (Vec::new(), Vec::new());
            p.encode_into(&mut a);
            o.encode_into(&mut b);
            prop_assert!(is_marked(&a) && is_marked(&b));
            prop_assert_eq!(Prepare::decode(&a), Some(p));
            prop_assert_eq!(Outcome::decode(&b), Some(o));
            prop_assert_eq!((Prepare::decode(&b), Outcome::decode(&a)), (None, None));
        }

        /// AC-2: no shorter or longer record is one.
        #[test]
        fn other_lengths_are_refused(p in prepare(), o in outcome(), cut in any::<prop::sample::Index>()) {
            let (mut a, mut b) = (Vec::new(), Vec::new());
            p.encode_into(&mut a);
            o.encode_into(&mut b);
            prop_assert_eq!(Prepare::decode(&a[..cut.index(a.len())]), None);
            prop_assert_eq!(Outcome::decode(&b[..cut.index(b.len())]), None);
            a.push(0);
            b.push(0);
            prop_assert_eq!((Prepare::decode(&a), Outcome::decode(&b)), (None, None));
        }

        #[test]
        fn no_bytes_make_it_panic(b in proptest::collection::vec(any::<u8>(), 0..64), kind in 1u8..3) {
            let mut r = u64::MAX.to_be_bytes().to_vec();
            r.push(kind);
            r.extend(b);
            let _ = (Prepare::decode(&r), Outcome::decode(&r));
        }
    }

    fn a_prepare(writes: &[&[u8]], locks: &[&[u8]]) -> Prepare {
        let branch = Branch {
            group: 1,
            term: 2,
            id: 3,
        };
        Prepare {
            branch,
            decider: branch,
            others: vec![],
            ts: Timestamp::from_u64(5),
            writes: writes.iter().map(|k| (Box::from(*k), None)).collect(),
            locks: locks
                .iter()
                .map(|k| (Box::from(*k), LockMode::Share))
                .collect(),
            moves: vec![],
        }
    }

    #[test]
    fn keys_out_of_order_or_twice_are_refused() {
        let decoded = |p: &Prepare| {
            let mut b = Vec::new();
            p.encode_into(&mut b);
            Prepare::decode(&b).is_some()
        };
        assert!(decoded(&a_prepare(&[b"a", b"b"], &[b"c", b"d"])));
        assert!(!decoded(&a_prepare(&[b"b", b"a"], &[])));
        assert!(!decoded(&a_prepare(&[b"a", b"a"], &[])));
        assert!(!decoded(&a_prepare(&[], &[b"d", b"c"])));
        assert!(!decoded(&a_prepare(&[], &[b"c", b"c"])));
    }

    /// With its own, a prepare names 64 groups at most.
    #[test]
    fn more_groups_than_may_be_are_refused() {
        // By hand: the writer asserts that it never names so many.
        let one = a_prepare(&[b"a"], &[]).branch;
        for (n, fits) in [(MAX_GROUPS - 1, true), (MAX_GROUPS, false)] {
            let mut b = vec![n as u8];
            (0..n).for_each(|_| put_branch(&mut b, &one));
            let read = Reader(&b).branches().map(|all| all.len());
            assert_eq!(read, fits.then_some(n));
        }
    }

    #[test]
    fn a_locked_key_that_is_written_is_named_once() {
        let len = |p: &Prepare| {
            let mut b = Vec::new();
            p.encode_into(&mut b);
            b.len()
        };
        let long: &[u8] = &[7; 100];
        assert_eq!(
            len(&a_prepare(&[long], &[long])),
            len(&a_prepare(&[long], &[]))
        );
    }
}
