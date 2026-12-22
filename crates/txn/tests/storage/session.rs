//! Clients: each runs one transaction at a time on whichever node serves, reading memory and
//! files as a session does.

use std::ops::Bound;

use pscale_bucket::{At, MergeScan, is_gone};
use pscale_fold::Replaced;
use pscale_sst::KeyRange;
use pscale_txn::{Branch, View as Snapshot, WaitPolicy};

use super::node::*;
use super::*;

/// What a transaction saw and did. A value is the tag its writer gave it.
#[derive(Clone, Debug)]
pub struct Txn {
    /// The first statement's.
    pub snapshot: Timestamp,
    /// Each statement read at a snapshot of its own.
    pub read_committed: bool,
    /// The snapshot, a key and the tag it had, none if it had no row: from point reads, and
    /// from scans for every key of the database.
    pub reads: Vec<(Timestamp, u8, Option<u64>)>,
    /// The keys it was told had no row, and gave one.
    pub inserts: BTreeSet<u8>,
    /// The last write of each key; none deletes.
    pub writes: BTreeMap<u8, Option<u64>>,
    pub at: Option<Timestamp>,
    /// Its name, if it prepared for a commit with other groups: `at` is theirs to say.
    pub branch: Option<Branch>,
    /// How it ended; none if it never came to its commit.
    pub end: Option<Outcome>,
}

pub type History = Arc<Mutex<Vec<Txn>>>;

pub fn key(k: u8) -> [u8; 9] {
    let mut b = [0u8; 9];
    b[..8].copy_from_slice(&db_of(k).to_be_bytes());
    b[8] = k;
    b
}

pub fn value(tag: u64) -> Vec<u8> {
    // Long enough that a few make a fold.
    [&tag.to_be_bytes()[..], &[tag as u8; 40]].concat()
}

pub fn tag(v: &[u8]) -> u64 {
    assert_eq!(v[8..], [v[7]; 40], "a value of another shape");
    u64::from_be_bytes(v[..8].try_into().unwrap())
}

/// Why a statement failed: the transaction is over.
struct Gone;

impl From<TxnError> for Gone {
    fn from(_: TxnError) -> Self {
        Gone
    }
}

impl From<FoldError> for Gone {
    fn from(e: FoldError) -> Self {
        assert!(super::world::expected(&e), "a read failed: {e:?}");
        Gone
    }
}

pub struct Client {
    pub p: Process,
    pub rng: Entropy,
    /// The transaction's own tag, in the bits above the statement's number.
    pub tag: u64,
    id: TxnId,
}

impl Client {
    pub fn new(p: Process, rng: Entropy, tag: u64) -> Self {
        let id = TxnId::default();
        Self { p, rng, tag, id }
    }

    /// Asks the engine until it answers, waiting on locks and commits, loading the files a new
    /// leader does not know yet.
    async fn ask<T>(
        &self,
        mut op: impl FnMut(&mut Engine, TxnId) -> Result<Step<Memory<T>>, TxnError>,
    ) -> Result<Memory<T>, Gone> {
        for _ in 0..PATIENCE {
            let got = {
                let mut s = self.p.state();
                op(s.engine().ok_or(Gone)?, self.id)?
            };
            match got {
                Step::Done(Memory::Below(Base {
                    bucket,
                    files: None,
                    ..
                })) => self.p.load(bucket).await?,
                Step::Done(answer) => return Ok(answer),
                Step::Wait(_) => self.p.time.sleep(Duration::from_millis(1)).await,
            }
        }
        Err(Gone)
    }

    async fn read(&self, view: Snapshot, k: u8) -> Result<Option<u64>, Gone> {
        let key = key(k);
        let read = |e: &mut Engine, id| {
            // As the store does: beside other reads if it can be.
            if let Some(m) = e.shared_read(id, view, &key) {
                return Ok(Step::Done(m.map(|v| v.map(tag))));
            }
            let step = e.read_at(id, view, &key)?;
            Ok(step.map(|m| m.map(|v| v.map(tag))))
        };
        match self.ask(read).await? {
            Memory::Has(v) => Ok(v),
            Memory::Below(b) => {
                let files = b.files.as_ref().expect("asked until known");
                let got = self.p.files[&b.bucket].get(files, &key, b.ts).await?;
                Ok(got.and_then(|f| f.value.map(|v| tag(&v))))
            }
        }
    }

    async fn scan(&self, view: Snapshot, db: u64) -> Result<BTreeMap<u8, u64>, Gone> {
        let mut rows = BTreeMap::new();
        let (start, end) = (db.to_be_bytes(), (db + 1).to_be_bytes());
        let m = MergeScan::new(KeyRange::new(&start, &end), view.ts());
        let mut m = m.with_chunk_rows(2);
        let mut replaced = Replaced::default();
        while m.rest().is_some() {
            let taken = self
                .ask(|e, id| {
                    let mut other = None;
                    let r = m.chunk(|range, chunk| {
                        let step = match e.shared_chunk(id, view, range, chunk) {
                            Some(m) => Step::Done(m),
                            None => e.scan_chunk(id, view, range, chunk).map_err(Some)?,
                        };
                        if let Step::Done(Memory::Has(files)) = step {
                            return Ok(files.map(|f| replaced.current(f)));
                        }
                        other = Some(step.map(|m| m.map(|_| ())));
                        Err(None)
                    });
                    match r {
                        Ok(()) => Ok(Step::Done(Memory::Has(()))),
                        Err(None) => Ok(other.expect("set above")),
                        Err(Some(e)) => Err(e),
                    }
                })
                .await?;
            assert_eq!(taken, Memory::Has(()));
            loop {
                let r = match m.advance() {
                    Ok(At::Row) => {
                        let (k, v) = m.row();
                        assert!(rows.insert(k[8], tag(v)).is_none(), "a row twice");
                        continue;
                    }
                    Ok(At::Fill) => m.fill().await,
                    Ok(At::End) => break,
                    Err(e) => Err(e),
                };
                let Err(e) = r else { continue };
                if !is_gone(&e) {
                    return Err(FoldError::from(e).into());
                }
                let files = m.files().expect("read from").clone();
                let bucket = files.manifest().bucket;
                let bucket = &self.p.files[&bucket];
                bucket.replace(&files, m.ts(), &mut replaced).await?;
                m.retake();
                break;
            }
        }
        let noted = |e: &mut Engine| {
            e.note_scan(
                self.id,
                view,
                Bound::Included(&start),
                Bound::Excluded(&end),
            )
        };
        noted(self.p.state().engine().ok_or(Gone)?)?;
        Ok(rows)
    }

    /// Runs one transaction to its end.
    pub async fn run(mut self, serializable: bool, history: History) {
        let read_only = self.rng.chance(0.3);
        let mut o = BeginOptions::new(match serializable {
            true => Isolation::Serializable,
            false => Isolation::RepeatableRead,
        });
        o.read_only = read_only;
        // SERIALIZABLE promises nothing beside transactions of other levels.
        let read_committed = !serializable && self.rng.chance(0.3);
        if read_committed {
            o.isolation = Isolation::ReadCommitted;
        }
        let (id, view) = {
            let mut s = self.p.state();
            let Some(e) = s.engine() else { return };
            let id = e.begin(o);
            (id, e.view(id).expect("a new transaction"))
        };
        self.id = id;
        let view = match self.snapshot_elsewhere(view, &o).await {
            Ok(view) => view,
            Err(Gone) => {
                if let Some(e) = self.p.state().engine() {
                    let _ = e.rollback(id);
                }
                return;
            }
        };
        let mut t = Txn {
            snapshot: view.ts(),
            read_committed,
            reads: Vec::new(),
            inserts: BTreeSet::new(),
            writes: BTreeMap::new(),
            at: None,
            branch: None,
            end: None,
        };
        if self.statements(&mut t, read_only).await.is_ok() {
            let spread = self.p.state().rest.is_some();
            // One that wrote nothing may have locked something.
            let prepares = spread && !read_only && self.rng.chance(0.5);
            let k = key(self.rng.below(6) as u8);
            let lock =
                |e: &mut Engine, id| Ok(e.lock_object(id, &k, LockMode::Share)?.map(Memory::Has));
            if prepares && (!t.writes.is_empty() || self.ask(lock).await.is_ok()) {
                return self.commit_with_others(t, history).await;
            }
            let id = self.id;
            let c = self.p.state().commit(id);
            match c {
                Ok(Commit::Done(_)) => t.end = Some(Outcome::Committed),
                Ok(Commit::Pending(ts)) => {
                    t.at = Some(ts);
                    // The client may be gone before it hears of it.
                    let i = {
                        let mut h = history.lock().unwrap();
                        t.end = Some(Outcome::Unknown);
                        h.push(t);
                        h.len() - 1
                    };
                    let end = self.p.outcome(id).await;
                    history.lock().unwrap()[i].end = Some(end);
                    return;
                }
                Ok(Commit::RolledBack) | Err(_) => {}
            }
        } else if let Some(e) = self.p.state().engine() {
            let _ = e.rollback(self.id);
        }
        history.lock().unwrap().push(t);
    }

    /// The view of a transaction that began in another group a while ago, or `view`.
    async fn snapshot_elsewhere(
        &mut self,
        view: Snapshot,
        o: &BeginOptions,
    ) -> Result<Snapshot, Gone> {
        let Some(rest) = self.p.state().rest.clone() else {
            return Ok(view);
        };
        let ts = {
            let known = &mut rest.lock().unwrap().snapshots;
            known.push(view.ts());
            let recent = known.len().min(150) as u64;
            known[known.len() - 1 - self.rng.below(recent) as usize]
        };
        if o.isolation != Isolation::RepeatableRead || self.rng.chance(0.5) {
            return Ok(view);
        }
        // Another transaction, whose snapshot this group has not seen.
        let old = self.id;
        {
            let mut s = self.p.state();
            let e = s.engine().ok_or(Gone)?;
            e.rollback(old)?;
            self.id = e.begin(*o);
        }
        for db in [db_of(0), db_of(3)] {
            let give = |e: &mut Engine, id| match e.snapshot_at(id, db, ts) {
                Ok(m) => Ok(Step::Done(m)),
                Err(e) => Err(e),
            };
            if self.ask(give).await.is_err() {
                rest.lock().unwrap().too_old += 1;
                return Err(Gone);
            }
        }
        rest.lock().unwrap().taken += 1;
        let view = self.p.state().engine().ok_or(Gone)?.view(self.id)?;
        assert_eq!(view.ts(), ts);
        Ok(view)
    }

    async fn commit_with_others(mut self, mut t: Txn, history: History) {
        t.branch = self.p.state().prepare(self.id, self.rng.chance(0.5));
        let Some(b) = t.branch else {
            history.lock().unwrap().push(t);
            return;
        };
        t.end = Some(Outcome::Unknown);
        let i = {
            let mut h = history.lock().unwrap();
            h.push(t);
            h.len() - 1
        };
        let end = super::prepared::decided(&self.p, self.id, b, &mut self.rng).await;
        history.lock().unwrap()[i].end = Some(end);
    }

    /// Writes one row and commits it; none if the node does not serve or refused.
    pub async fn put(mut self, k: u8) -> Option<Outcome> {
        self.id = {
            let mut s = self.p.state();
            let e = s.engine()?;
            e.begin(BeginOptions::new(Isolation::ReadCommitted))
        };
        let (key, v) = (key(k), value(self.tag));
        let write = |e: &mut Engine, id| Ok(e.write(id, &key, Some(&v), false)?.map(Memory::Has));
        self.ask(write).await.ok()?;
        let c = self.p.state().commit(self.id);
        match c {
            Ok(Commit::Pending(_)) => Some(self.p.outcome(self.id).await),
            _ => None,
        }
    }

    /// The newest rows of both databases, as a new transaction scans them; none if the node does
    /// not serve.
    pub async fn everything(mut self) -> Option<BTreeMap<u8, u64>> {
        let view = {
            let mut s = self.p.state();
            let e = s.engine()?;
            let mut o = BeginOptions::new(Isolation::RepeatableRead);
            o.read_only = true;
            self.id = e.begin(o);
            e.view(self.id).ok()?
        };
        let mut rows = BTreeMap::new();
        for db in [db_of(0), db_of(3)] {
            rows.append(&mut self.scan(view, db).await.ok()?);
        }
        for k in 0..KEYS {
            assert_eq!(
                self.read(view, k).await.ok()?,
                rows.get(&k).copied(),
                "key {k}"
            );
        }
        self.p.state().engine()?.rollback(self.id).ok()?;
        Some(rows)
    }

    async fn statements(&mut self, t: &mut Txn, read_only: bool) -> Result<(), Gone> {
        for n in 0..1 + self.rng.below(5) {
            let think = self.rng.below(if read_only { 60 } else { 6 });
            self.p.time.sleep(Duration::from_millis(think)).await;
            let k = self.rng.below(u64::from(KEYS)) as u8;
            let view = {
                let mut s = self.p.state();
                let e = s.engine().ok_or(Gone)?;
                e.statement(self.id)?;
                e.view(self.id)?
            };
            let new = self.tag << 8 | n;
            if self.p.state().rest.is_some() && !read_only && self.rng.chance(0.2) {
                let mode = [LockMode::KeyShare, LockMode::Share][self.rng.below(2) as usize];
                let key = key(k);
                let lock = |e: &mut Engine, id| {
                    let step = e.lock_row(id, &key, mode, WaitPolicy::Block)?;
                    Ok(step.map(Memory::Has))
                };
                self.ask(lock).await?;
                continue;
            }
            match self.rng.below(14) {
                0..5 => {
                    let v = self.read(view, k).await?;
                    match t.writes.get(&k) {
                        Some(own) => assert_eq!(v, *own, "its own write"),
                        None => t.reads.push((view.ts(), k, v)),
                    }
                }
                5..7 => {
                    let db = db_of(k);
                    let mut rows = self.scan(view, db).await?;
                    let own = t.writes.iter().filter(|(k, _)| db_of(**k) == db);
                    for (k, own) in own {
                        assert_eq!(rows.remove(k), *own, "its own write");
                    }
                    let others = (0..KEYS).filter(|k| db_of(*k) == db && !t.writes.contains_key(k));
                    let others: Vec<u8> = others.collect();
                    t.reads
                        .extend(others.iter().map(|k| (view.ts(), *k, rows.get(k).copied())));
                }
                _ if read_only => {}
                10..12 => self.update(t, view, k, new).await?,
                12.. => self.insert(t, k, new).await?,
                w => {
                    let new = (w < 9).then_some(new);
                    let (key, v) = (key(k), new.map(value));
                    let write = |e: &mut Engine, id| {
                        let step = e.write(id, &key, v.as_deref(), false)?;
                        Ok(step.map(Memory::Has))
                    };
                    self.ask(write).await?;
                    t.writes.insert(k, new);
                }
            }
        }
        Ok(())
    }

    /// Changes the row `view` sees under `k`, if any, where it is now.
    async fn update(&self, t: &mut Txn, view: Snapshot, k: u8, new: u64) -> Result<(), Gone> {
        let seen = self.read(view, k).await?;
        if !t.writes.contains_key(&k) {
            t.reads.push((view.ts(), k, seen));
        }
        if seen.is_none() {
            return Ok(());
        }
        let (key, v) = (key(k), value(new));
        let lock = |e: &mut Engine, id| {
            let step = e.lock_current(id, view, &key, LockMode::NoKeyUpdate)?;
            Ok(step.map(Memory::Has))
        };
        match self.ask(lock).await? {
            Memory::Has(Current::Same | Current::Changed(_)) => {}
            _ => return Ok(()),
        }
        let write = |e: &mut Engine, id| Ok(e.write(id, &key, Some(&v), false)?.map(Memory::Has));
        self.ask(write).await?;
        t.writes.insert(k, Some(new));
        Ok(())
    }

    /// Inserts a row under `k` if there is none.
    async fn insert(&self, t: &mut Txn, k: u8, new: u64) -> Result<(), Gone> {
        let (key, v) = (key(k), value(new));
        let mut known = None;
        for _ in 0..PATIENCE {
            let insert = |e: &mut Engine, id| e.insert_unique(id, &key, &v, known.as_ref());
            match self.ask(insert).await? {
                Memory::Has(Insert::Inserted) => {
                    if !t.writes.contains_key(&k) {
                        t.inserts.insert(k);
                    }
                    t.writes.insert(k, Some(new));
                    return Ok(());
                }
                Memory::Has(Insert::Exists) => {
                    let own = t.writes.get(&k);
                    assert!(own.is_none_or(Option::is_some), "it deleted it itself");
                    return Ok(());
                }
                Memory::Below(b) => {
                    let files = b.files.expect("asked until known");
                    let found = self.p.files[&b.bucket].get(&files, &key, b.ts).await?;
                    let live = found.is_some_and(|f| f.value.is_some());
                    known = Some(Known { files, live });
                }
            }
        }
        Err(Gone)
    }
}
