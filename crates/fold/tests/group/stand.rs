//! A stand-in for the search indexes (decision OQ-78): one for each database wanted, whose segments
//! are the rows themselves, so that a test can hold them against the history.

use super::*;

mod set;
use set::*;

use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use pscale_blob::Priority;
use pscale_bucket::manifest::MAX_SET;
use pscale_bucket::store::pack_key;
use pscale_bucket::{Frozen, Search};
use pscale_fold::Indexes;
use pscale_fold::indexes::{Change, Done, Job, Sealed, Set, Turn};

/// What the tests ask of the indexes, on every node.
#[derive(Default)]
pub struct Wishes {
    /// The databases to have one.
    pub want: Vec<u64>,
    /// They have no work to do between folds.
    pub idle: bool,
    /// How the next seals go wrong.
    pub broken: Option<Broken>,
    /// How their work between folds does.
    pub bad: Option<Bad>,
    /// When they ask to be asked again.
    pub next: Option<Timestamp>,
    /// Packs made, each with its number: no two have the same bytes.
    made: u64,
    /// Every commit so far.
    pub(super) rows: Vec<Row>,
}

impl Wishes {
    pub fn made(&self) -> u64 {
        self.made
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Broken {
    /// It says which indexes lack the part.
    Says,
    Panics,
    /// It names a pack that it did not write.
    Lies,
    /// Its set is longer than a manifest takes.
    Long,
}

/// What a job does wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bad {
    /// It is not even planned.
    PanicsFirst,
    Panics,
    Fails,
    /// It writes a pack under another name than it was given.
    Misnames,
    /// It would write more packs than a claim covers.
    TooMany,
    /// It changes nothing.
    Idles,
}

/// Changes the set by a function of it and of the manifest's freeze.
struct By<F>(F);

impl<F: Fn(&mut Indices, u64) -> bool + Send + Sync> Change for By<F> {
    fn apply(&self, now: Option<&Search>, freeze_index: u64) -> Option<Set> {
        let mut set = match now {
            Some(s) => Indices::read(&s.set),
            None => Indices {
                position: freeze_index,
                all: Vec::new(),
            },
        };
        (self.0)(&mut set, freeze_index).then(|| set.write())
    }
}

fn change(f: impl Fn(&mut Indices, u64) -> bool + Send + Sync + 'static) -> Arc<dyn Change> {
    Arc::new(By(f))
}

fn db(key: &[u8]) -> u64 {
    u64::from_be_bytes(key[..8].try_into().unwrap())
}

fn borrowed(r: &Row) -> (&[u8], u64, Option<&[u8]>) {
    (&r.0, r.1, r.2.as_deref())
}

/// The indexes as the leader of one term has them.
pub(super) struct Stand {
    pub(super) wishes: Arc<Mutex<Wishes>>,
    pub(super) term: u64,
    pub(super) blob: Blob,
}

/// A change to a set that no manifest has room for.
struct Long(Arc<dyn Change>);

impl Change for Long {
    fn apply(&self, now: Option<&Search>, freeze_index: u64) -> Option<Set> {
        let mut set = self.0.apply(now, freeze_index)?;
        set.bytes = [&set.bytes[..], &vec![0; MAX_SET]].concat().into();
        Some(set)
    }
}

fn some(f: impl Fn(&mut Indices, u64) -> bool + Send + Sync + 'static) -> Option<Arc<dyn Change>> {
    Some(change(f))
}

struct Work<F>(u32, F);

impl<F> Job for Work<F>
where
    F: FnOnce(Vec<u128>) -> BoxFuture<'static, Option<Done>> + Send + 'static,
{
    fn packs(&self) -> u32 {
        self.0
    }
    fn run(self: Box<Self>, names: Vec<u128>) -> BoxFuture<'static, Option<Done>> {
        (self.1)(names)
    }
}

fn job(
    packs: u32,
    run: impl FnOnce(Vec<u128>) -> BoxFuture<'static, Option<Done>> + Send + 'static,
) -> Option<Box<dyn Job>> {
    Some(Box::new(Work(packs, run)))
}

impl Stand {
    /// The number of the next pack.
    fn number(&self) -> u64 {
        let mut w = self.wishes.lock().unwrap();
        w.made += 1;
        w.made
    }

    /// Leaves out the index of `db`, if any, and begins it anew if `anew`.
    fn begin(&self, db: u64, anew: bool) -> Option<Box<dyn Job>> {
        let (wishes, term) = (self.wishes.clone(), self.term);
        job(0, move |_| {
            // All that is committed: the memory has what came after it.
            let from = wishes.lock().unwrap().rows.last().map_or(0, |r| r.1);
            let done = Done {
                packs: vec![],
                change: some(move |set, at| {
                    // A fold went without the indexes.
                    let lacking = set.position != at;
                    set.all.iter_mut().for_each(|i| i.behind |= lacking);
                    set.position = at;
                    set.all.retain(|i| i.db != db);
                    if anew {
                        set.all.push(Index {
                            db,
                            from,
                            building: Some((term, 0)),
                            behind: false,
                            packs: vec![],
                        });
                    }
                    true
                }),
                snapshot: anew,
            };
            async { Some(done) }.boxed()
        })
    }

    fn bad(&self, bad: Bad) -> Option<Box<dyn Job>> {
        assert_ne!(bad, Bad::PanicsFirst, "a plan that panics");
        let bytes = pack(self.number(), []);
        let packs = match bad {
            Bad::TooMany => pscale_fold::MAX_OUTPUTS + 1,
            _ => 1,
        };
        job(packs, move |names| {
            async move {
                assert_ne!(bad, Bad::Panics, "a job that panics");
                let name = names[0] ^ u128::from(bad == Bad::Misnames);
                (bad != Bad::Fails).then(|| Done {
                    packs: vec![(name, bytes)],
                    change: some(move |set, _| bad == Bad::Idles && set.position > 0),
                    snapshot: false,
                })
            }
            .boxed()
        })
    }

    /// One turn of the build of `i`: the rows of some of the keys.
    fn turn(&self, i: Index, turn: u64) -> Option<Box<dyn Job>> {
        let number = self.number();
        let rows = self.wishes.lock().unwrap().rows.clone();
        job(1, move |names| {
            let of = |r: &&Row| {
                db(&r.0) == i.db && r.1 <= i.from && u64::from(*r.0.last().unwrap()) % TURNS == turn
            };
            let picked: Vec<_> = rows.iter().filter(of).map(borrowed).collect();
            let name = names[0];
            let wrote = !picked.is_empty();
            let done = Done {
                packs: wrote
                    .then(|| (name, pack(number, picked)))
                    .into_iter()
                    .collect(),
                change: some(move |set, _| {
                    let same = |o: &&mut Index| (o.db, o.building) == (i.db, i.building);
                    let Some(now) = set.all.iter_mut().find(same).filter(|n| n.from == i.from)
                    else {
                        return false;
                    };
                    now.packs.extend(wrote.then_some((name, number)));
                    let next = i.building.map(|(term, n)| (term, n + 1));
                    now.building = next.filter(|(_, n)| *n < TURNS);
                    true
                }),
                snapshot: false,
            };
            async { Some(done) }.boxed()
        })
    }

    fn merge(&self, i: Index) -> Option<Box<dyn Job>> {
        let (blob, number) = (self.blob.clone(), self.number());
        job(1, move |names| {
            async move {
                let mut rows = Vec::new();
                for &(p, _) in &i.packs {
                    let key = pack_key(BUCKET, p);
                    let got = blob.get(&key, ByteRange::Full, Priority::Background).await;
                    let of = unpack(&got.ok()?.bytes);
                    rows.extend(of.into_iter().filter(|r| db(&r.0) == i.db));
                }
                let name = names[0];
                Some(Done {
                    packs: vec![(name, pack(number, rows.iter().map(borrowed)))],
                    change: some(move |set, _| {
                        let same = |o: &&mut Index| (o.db, o.from) == (i.db, i.from);
                        let Some(now) = set.all.iter_mut().find(same) else {
                            return false;
                        };
                        if !now.packs.starts_with(&i.packs) {
                            return false;
                        }
                        now.packs.splice(..i.packs.len(), [(name, number)]);
                        true
                    }),
                    snapshot: false,
                })
            }
            .boxed()
        })
    }
}

impl Indexes for Stand {
    fn seal<'a>(
        &'a self,
        now: &'a Manifest,
        part: &'a Arc<Frozen>,
        name: u128,
    ) -> BoxFuture<'a, Sealed> {
        let broken = self.wishes.lock().unwrap().broken;
        assert_ne!(broken, Some(Broken::Panics), "a seal that panics");
        let set = Indices::of(Some(now)).expect("only for a bucket with a set");
        let base = now.freeze_index;
        // For each index that is whole, whether the part has something for it.
        let mut sealed: Vec<(u64, u64, bool)> = Vec::new();
        let mut rows = Vec::new();
        for i in set.all.iter().filter(|i| !i.behind && set.position == base) {
            let all = part.table().iter();
            let of = all.filter(|(k, v)| db(k) == i.db && v.ts.as_u64() > i.from);
            let before = rows.len();
            rows.extend(of.map(|(k, v)| (k, v.ts.as_u64(), v.value)));
            sealed.push((i.db, i.from, rows.len() > before));
        }
        if broken == Some(Broken::Says) {
            sealed.clear();
            rows.clear();
        }
        let wrote = !rows.is_empty() && broken != Some(Broken::Lies);
        let number = self.number();
        let sealed = Sealed {
            pack: wrote.then(|| pack(number, rows)),
            change: change(move |set, index| {
                let whole = set.position == base;
                set.position = index;
                for i in &mut set.all {
                    let of = |s: &&(u64, u64, bool)| (s.0, s.1) == (i.db, i.from);
                    match sealed.iter().find(of) {
                        Some((.., some)) if whole => i.packs.extend(some.then_some((name, number))),
                        _ => i.behind = true,
                    }
                }
                true
            }),
        };
        if broken == Some(Broken::Long) {
            let long = Arc::new(Long(sealed.change.clone()));
            return async {
                Sealed {
                    change: long,
                    ..sealed
                }
            }
            .boxed();
        }
        async { sealed }.boxed()
    }

    fn job(&self, Turn { now, .. }: Turn<'_>) -> Option<Box<dyn Job>> {
        let (want, bad) = {
            let w = self.wishes.lock().unwrap();
            if w.idle {
                return None;
            }
            (w.want.clone(), w.bad)
        };
        if let Some(bad) = bad {
            return self.bad(bad);
        }
        let set = Indices::of(now.map(|m| &**m)).unwrap_or_default();
        let at = now.map_or(0, |m| m.freeze_index);
        for i in &set.all {
            if !want.contains(&i.db) {
                return self.begin(i.db, false);
            }
            let others = i.building.is_some_and(|(term, _)| term != self.term);
            if i.behind || others || set.position != at {
                return self.begin(i.db, true);
            }
        }
        let missing = |w: &&u64| set.all.iter().all(|i| i.db != **w);
        if let Some(&db) = want.iter().find(missing) {
            return self.begin(db, true);
        }
        for i in set.all {
            match i.building {
                Some((_, turn)) => return self.turn(i, turn),
                None if i.packs.len() >= MERGED => return self.merge(i),
                None => {}
            }
        }
        None
    }

    fn rest(&self) {}

    fn any(&self) -> bool {
        true
    }

    fn next(&self) -> Option<Timestamp> {
        let w = self.wishes.lock().unwrap();
        let (bad, next) = (w.bad, w.next);
        drop(w);
        assert_ne!(bad, Some(Bad::PanicsFirst), "a question that panics");
        next
    }
}

impl Group {
    /// From now on these databases are to have an index, and no other.
    pub fn want(&self, dbs: &[u64]) {
        self.wishes().want = dbs.to_vec();
    }

    pub fn wishes(&self) -> MutexGuard<'_, Wishes> {
        self.wishes.lock().unwrap()
    }

    /// Every pack in the store.
    pub fn packs(&self) -> usize {
        let page = self.run(self.store.list("", None)).unwrap();
        page.keys
            .iter()
            .filter(|k| k.as_str().contains("/search/"))
            .count()
    }

    /// The databases whose index is ready and lacks nothing.
    pub fn usable(&self, m: &Manifest) -> Vec<u64> {
        let set = Indices::of(Some(m)).unwrap_or_default();
        let whole =
            |i: &&Index| i.building.is_none() && !i.behind && set.position == m.freeze_index;
        set.all.iter().filter(whole).map(|i| i.db).collect()
    }

    /// Each pack that `m` names is there, each snapshot of a build is in the log, and each usable index has exactly
    /// the versions of its rows up to the last fold, or to its build's snapshot if that is later.
    pub fn assert_indexes(&self, m: &Manifest) {
        let set = Indices::of(Some(m)).unwrap_or_default();
        let floor = self.installs().iter().map(|i| i.floor.as_u64()).max();
        let usable = self.usable(m);
        let mut named = Vec::new();
        for i in &set.all {
            assert!(
                Some(i.from) <= floor || i.from == 0,
                "a snapshot the log lacks"
            );
            named.extend(i.packs.iter().map(|p| p.0));
            let mut got = Vec::new();
            for &(p, n) in &i.packs {
                let there = self.store.peek(&pack_key(BUCKET, p));
                let there = there.unwrap_or_else(|| panic!("pack {p:032x} is named and gone"));
                assert_eq!(number(&there), n, "other bytes than its editor wrote");
                got.extend(unpack(&there).into_iter().filter(|r| db(&r.0) == i.db));
            }
            if !usable.contains(&i.db) {
                continue;
            }
            let most = i.from.max(m.folded_through);
            let rows = &self.wishes().rows;
            let want = rows.iter().filter(|r| db(&r.0) == i.db && r.1 <= most);
            let mut want: Vec<Row> = want.cloned().collect();
            want.sort();
            got.sort();
            assert_eq!(got, want, "the index of {}", i.db);
        }
        named.sort();
        named.dedup();
        assert_eq!(m.search.as_ref().map_or(&[][..], |s| &s.packs), named);
    }

    /// Once all that waited is deleted, the store has what `f`'s manifest names, and nothing else.
    pub fn assert_no_more(&self, f: &Folder<NoZones>, what: &str) {
        let m = f.manifest().unwrap();
        assert_eq!(self.objects().len(), m.set.ssts.len(), "{what}: files left");
        let packs = m.search.as_ref().map_or(0, |s| s.packs.len());
        assert_eq!(self.packs(), packs, "{what}: packs left");
    }
}
