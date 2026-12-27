//! What the rows that a statement writes refer to (`RI_FKey_check`).

use std::ops::Range;
use std::pin::pin;
use std::sync::Arc;

use pscale_catalog::{Snapshot, Table};
use pscale_exec::memory::Reservation;
use pscale_exec::types::Datum;
use pscale_sql::foreign::ForeignKey;
use pscale_store::{At, StoreError};
use pscale_txn::{RowOp, RowOps, TxnError};

use super::keying::{Keying, Look};
use super::words::{looking, not_as_seen};
use super::{missing, mixed};
use crate::error::{Failure, Result, concurrent_update};
use crate::run::Statement;

/// One foreign key that the rows written are to keep.
pub(crate) struct Refers<'a> {
    pub(super) key: Arc<ForeignKey>,
    child: &'a Table,
    parent: &'a Table,
    keying: Keying,
    /// The rows of the other table's group.
    pub(super) at: At<'a>,
    /// What those are stored under, where they are found by an index.
    pub(super) heap: Option<u32>,
    /// Whether another write of the same statement may take them away, so that they are looked for at its end.
    again: bool,
}

/// What a write has to do with foreign keys: those of all tables that its rows are in.
#[derive(Default)]
pub(crate) struct Watch<'a> {
    pub(crate) refers: Vec<Refers<'a>>,
    /// The columns that others refer to, if it may take away values of them.
    pub(crate) referred: Vec<usize>,
}

/// Columns that a write is about.
#[derive(Clone, Copy)]
pub(crate) enum Columns<'c> {
    None,
    These(&'c [usize]),
    All,
}

impl Columns<'_> {
    fn has(&self, c: &usize) -> bool {
        match self {
            Columns::None => false,
            Columns::These(these) => these.contains(c),
            Columns::All => true,
        }
    }
}

/// Whether rows may be there that have some values and some nulls, which `MATCH FULL` forbids: an update
/// that leaves them so is refused (`RI_FKey_fk_upd_check_required`).
fn is_unsure(k: &ForeignKey) -> bool {
    k.full && !k.valid
}

impl<'a> Watch<'a> {
    /// Adds those of `table`: the write `gives` columns values, and `takes` such as were there.
    pub(crate) async fn add(
        &mut self,
        st: &'a Statement,
        table: &'a Table,
        (gives, takes): (Columns<'_>, Columns<'_>),
    ) -> Result<()> {
        // A row's own key changing makes it another one for a check that is still to come.
        let moves = table.rows.primary_key.iter().any(|c| gives.has(c));
        for k in &table.foreign {
            let unsure = is_unsure(k) && !matches!(gives, Columns::None);
            if moves || unsure || k.columns.iter().any(|c| gives.has(c)) {
                self.refers.push(Refers::new(st, k, table).await?);
            }
        }
        for k in &table.referred {
            if k.keys.iter().any(|c| takes.has(c)) {
                self.referred.extend(&k.keys);
            }
        }
        self.referred.sort_unstable();
        self.referred.dedup();
        Ok(())
    }

    /// Adds to `refs` what `new` refers to, stored under `key`; `old` is what it was before, under the
    /// same key if `stays`. `own` are those of [`Watch::refers`] that are of its table.
    pub(crate) fn refer(
        &self,
        st: &Statement,
        refs: &mut Refs,
        (key, new): (&[u8], &[Datum]),
        (old, own): (Option<&[Datum]>, Range<usize>),
    ) -> Result<()> {
        for i in own {
            let r = &self.refers[i];
            let same = |c: &usize| old.is_some_and(|old| old[*c] == new[*c]);
            let is_mixed = || {
                let mut nulls = r.key.columns.iter().map(|c| new[*c].is_null());
                nulls.clone().any(|n| n) && !nulls.all(|n| n)
            };
            if !r.key.columns.iter().all(same) || is_unsure(&r.key) && is_mixed() {
                refs.add(i, r, st, key, new)?;
            }
        }
        Ok(())
    }
}

impl<'a> Refers<'a> {
    pub(super) async fn new(
        st: &'a Statement,
        k: &Arc<ForeignKey>,
        child: &'a Table,
    ) -> Result<Refers<'a>> {
        let parent = st.catalog.by_id(k.of).ok_or_else(super::fire::lost)?;
        let keying = Keying::to_parent(k, child, parent)?;
        let by_rows = keying.is_of_rows(parent);
        Ok(Refers {
            key: Arc::clone(k),
            child,
            parent,
            keying,
            heap: (!by_rows).then(|| parent.rows.stored_under()).transpose()?,
            again: st.changes.contains(&u64::from(k.of)),
            at: st
                .stop
                .unless(pin!(st.txn.at(parent.group_near(child.group))))
                .await?,
        })
    }

    /// The key that `row` refers to, over `out`; none if it need not refer to any.
    pub(super) fn sought(
        &self,
        st: &Statement,
        row: &[Datum],
        out: &mut Vec<u8>,
    ) -> Result<Sought> {
        let look = self.keying.write(st, row, out);
        let look = look.map_err(|e| self.looking(e))?;
        let some = || self.key.columns.iter().any(|c| !row[*c].is_null());
        Ok(match look {
            Look::Key => Sought::Row,
            Look::Never => Sought::Nothing,
            Look::Null if self.key.full && some() => Sought::Mixed,
            Look::Null => Sought::Free,
        })
    }

    /// Whether `row` need not refer to any; else the key that it refers to is in `out`, or nothing if there
    /// can be none.
    pub(super) fn is_free(&self, st: &Statement, row: &[Datum], out: &mut Vec<u8>) -> Result<bool> {
        Ok(match self.sought(st, row, out)? {
            Sought::Free => true,
            Sought::Row => false,
            Sought::Nothing | Sought::Mixed => {
                out.clear();
                false
            }
        })
    }

    /// The first of the rows that `ops` ask for that is not there; nobody changes any of them now.
    pub(super) async fn missing_of(&self, st: &Statement, ops: &RowOps) -> Result<Option<usize>> {
        let mut from = 0;
        loop {
            let ran = self.at.run_rows(st.view, ops, from);
            let ran = async { Ok::<_, Failure>(ran.await) };
            let (done, ran) = st.stop.unless(pin!(ran)).await?;
            ran?;
            if done == ops.len() {
                return Ok(None);
            }
            let op = ops.get(done);
            let read = self.at.read_latest(op.key(), |r| r.is_some());
            if !st.stop.unless(pin!(read)).await? {
                return Ok(Some(done));
            }
            from = done + 1;
        }
    }

    /// `row` of `child` breaks it.
    pub(super) fn broken(&self, st: &Statement, row: &[Datum]) -> Failure {
        match self.key.full && self.key.columns.iter().any(|c| row[*c].is_null()) {
            true => mixed(&self.key, self.child),
            false => missing(&self.key, (self.child, self.parent), row, &st.style),
        }
    }

    /// Whether the row under `key` is there, waiting for who may be about to take it away.
    pub(super) async fn is_there(&self, st: &Statement, key: &[u8]) -> Result<bool> {
        let asked = async {
            let r = self.at.refer(st.view, key, self.heap).await;
            r.map_err(|e| match e {
                // Postgres does not tell the two apart here.
                StoreError::Txn(TxnError::ConcurrentDelete) => not_as_seen(),
                e => concurrent_update(e),
            })
        };
        let asked = st.stop.unless(pin!(asked)).await;
        asked.map_err(|e| self.looking(e))
    }

    fn looking(&self, e: Failure) -> Failure {
        looking(e, &self.key, (self.child, self.parent), true)
    }
}

/// What a row's values ask for.
pub(super) enum Sought {
    /// The row under a key.
    Row,
    /// One that cannot be.
    Nothing,
    /// None, as one of them is null.
    Free,
    /// Not all of them are null, as they would have to be.
    Mixed,
}

/// One row's reference.
struct Ref {
    /// Which of [`Watch::refers`].
    by: usize,
    /// The key of the row that refers, and that of the other, in [`Refs::bytes`]; empty if there is
    /// none to be found.
    row: Range<usize>,
    to: Range<usize>,
}

/// What the rows of a list refer to.
#[derive(Default)]
pub(crate) struct Refs {
    bytes: Vec<u8>,
    all: Vec<Ref>,
    room: Vec<u8>,
}

impl Refs {
    pub(crate) fn len(&self) -> usize {
        self.all.len()
    }

    pub(crate) fn bytes(&self) -> usize {
        self.bytes.len()
    }

    pub(crate) fn capacity(&self) -> usize {
        self.bytes.capacity() + self.room.capacity() + self.all.capacity() * size_of::<Ref>()
    }

    pub(crate) fn clear(&mut self) {
        self.bytes.clear();
        self.all.clear();
    }

    /// The rows of these did not come to be written as they were to be.
    pub(crate) fn forget(&mut self, these: Range<usize>) {
        for r in &mut self.all[these] {
            r.row = 0..0;
        }
    }

    fn add(
        &mut self,
        by: usize,
        r: &Refers<'_>,
        st: &Statement,
        key: &[u8],
        row: &[Datum],
    ) -> Result<()> {
        let there = match r.sought(st, row, &mut self.room)? {
            Sought::Free => return Ok(()),
            Sought::Row => true,
            Sought::Nothing | Sought::Mixed => false,
        };
        let at = self.bytes.len();
        self.bytes.extend_from_slice(key);
        let to = self.bytes.len();
        if there {
            self.bytes.extend_from_slice(&self.room);
        }
        self.all.push(Ref {
            by,
            row: at..to,
            to: to..self.bytes.len(),
        });
        Ok(())
    }

    /// Finds and locks the rows referred to; those that are not there at once are `left` to be looked at
    /// again.
    pub(crate) async fn look(
        &mut self,
        st: &Statement,
        refers: &[Refers<'_>],
        left: &mut Pending,
    ) -> Result<()> {
        if self.all.is_empty() {
            return Ok(());
        }
        let mut found = vec![false; self.all.len()];
        // Behind one that has to be waited for the others are left as well: nothing of them is held while it
        // is waited for, in their order.
        let mut waits = false;
        let mut ops = RowOps::default();
        for (by, r) in refers.iter().enumerate() {
            ops.clear();
            // Which operation is about each reference.
            let mut asks: Vec<(usize, usize)> = Vec::new();
            let mut last = 0..0;
            for (i, one) in self.all.iter().enumerate() {
                if r.again || one.by != by || one.to.is_empty() || one.row.is_empty() {
                    continue;
                }
                if last.is_empty() || self.bytes[last.clone()] != self.bytes[one.to.clone()] {
                    ops.push(RowOp::Refer(&self.bytes[one.to.clone()], r.heap));
                    last = one.to.clone();
                }
                asks.push((i, ops.len() - 1));
            }
            let mut there = vec![true; ops.len()];
            let mut from = 0;
            while from < ops.len() && !waits {
                let ran = r.at.run_rows(st.view, &ops, from);
                let ran = async { Ok::<_, Failure>(ran.await) };
                let (done, ran) = st.stop.unless(pin!(ran)).await?;
                ran?;
                from = done + 1;
                if let Some(t) = there.get_mut(done) {
                    *t = false;
                    let op = ops.get(done);
                    let read = r.at.read_latest(op.key(), |r| r.is_some());
                    waits = st.stop.unless(pin!(read)).await?;
                }
            }
            if let Some(rest) = there.get_mut(from..).filter(|_| waits) {
                rest.fill(false);
            }
            asks.iter().for_each(|(i, op)| found[*i] = there[*op]);
        }
        for (one, _) in self.all.iter().zip(&found).filter(|(_, found)| !**found) {
            if !one.row.is_empty() {
                left.add(refers[one.by].key.id, &self.bytes[one.row.clone()])?;
            }
        }
        self.clear();
        Ok(())
    }
}

/// Rows that are still to be looked at: whether what they refer to is there.
#[derive(Clone)]
pub(crate) struct Pending {
    bytes: Vec<u8>,
    /// The foreign key, and up to where the row's key goes.
    all: Vec<(u32, usize)>,
    held: Arc<Reservation>,
}

impl Pending {
    pub(crate) fn new(held: Reservation) -> Self {
        Pending {
            bytes: Vec::new(),
            all: Vec::new(),
            held: Arc::new(held),
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.all.is_empty()
    }

    /// About what it takes.
    pub(super) fn bytes(&self) -> usize {
        self.bytes.len() + self.all.len() * size_of::<(u32, usize)>()
    }

    pub(super) fn add(&mut self, key: u32, row: &[u8]) -> Result<()> {
        if let Some(held) = Arc::get_mut(&mut self.held) {
            held.grow(row.len() + size_of::<(u32, usize)>())?;
        }
        self.bytes.extend_from_slice(row);
        self.all.push((key, self.bytes.len()));
        Ok(())
    }

    /// Each in the order in which they came.
    pub(super) fn iter(&self) -> impl Iterator<Item = (u32, &[u8])> {
        let mut from = 0;
        self.all.iter().map(move |(k, to)| {
            let row = &self.bytes[from..*to];
            from = *to;
            (*k, row)
        })
    }
}

/// The foreign key `id` of `table` or of one of its partitions, if it is still there, and which of them
/// has it.
pub(super) fn key_of(
    catalog: &Snapshot,
    table: u32,
    id: u32,
) -> Option<(&Table, &Arc<ForeignKey>)> {
    let table = catalog.by_id(table)?;
    let own = |t: &Table| t.foreign.iter().position(|k| k.id == id);
    let mut all = std::iter::once(table).chain(catalog.parts(table));
    all.find_map(|t| Some((&**t, &t.foreign[own(t)?])))
}
