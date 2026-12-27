//! The tables that the rows of a write are in: the one that the statement names, or if that is divided
//! (decision OQ-102) those of its partitions that rows went to so far. A row is written as one of its
//! partition's, under that one's indexes, constraints and names (`ExecFindPartition`).

use std::ops::Range;
use std::pin::pin;

use pscale_catalog::{Table, Violation, key};
use pscale_exec::divide::{Share, hash};
use pscale_exec::func::quote_ident;
use pscale_exec::plan::Action;
use pscale_exec::types::Datum;
use pscale_sql::plan::program::{Write, WriteKind};
use pscale_sql::{Division, SqlError, SqlState};
use pscale_store::{At, StoreError};
use pscale_txn::{LockMode, RowOps};

use super::{Target, index_of};
use crate::error::{Failure, Result};
use crate::foreign::{Columns, Watch};
use crate::run::Statement;

#[cold]
fn corrupt(what: &str) -> Failure {
    SqlError::internal(what).into()
}

/// One of them, and how its rows are keyed.
pub(super) struct Leaf<'a> {
    pub(super) table: &'a Table,
    /// The rows of its group.
    pub(super) at: At<'a>,
    /// The columns that a primary key or a unique index has.
    pub(super) keyed: Vec<usize>,
    /// Its foreign keys among those that the write watches.
    pub(super) refers: Range<usize>,
    /// The indexes that `ON CONFLICT` names, as they are its own; 0 is the primary key.
    pub(super) arbiters: Option<Vec<u32>>,
}

/// The leaves by which a row is found and written.
#[derive(Default)]
pub(super) struct Place {
    pub(super) from: usize,
    pub(super) to: usize,
    /// Why it is in none.
    pub(super) refused: Option<Failure>,
}

/// The rows that the table named may have, if it is a partition itself.
pub(super) struct Within<'a> {
    by: &'a Division,
    share: Share,
}

impl<'a> Within<'a> {
    pub(super) fn new(st: &'a Statement, table: &Table) -> Result<Option<Self>> {
        let Some(part) = &table.part else {
            return Ok(None);
        };
        let parent = st.catalog.by_id(part.parent);
        let by = parent.and_then(|p| p.def.divided.as_deref());
        let share = part.share;
        let by = by.ok_or_else(|| corrupt("a partition of no table"))?;
        Ok(Some(Within { by, share }))
    }
}

impl<'a> Leaf<'a> {
    /// `table` for the write `w`, which gives and takes `columns`; its foreign keys go to `watch`.
    pub(super) async fn new(
        st: &'a Statement,
        w: &Write,
        table: &'a Table,
        columns: (Columns<'_>, Columns<'_>),
        watch: &mut Watch<'a>,
    ) -> Result<Self> {
        let mut keyed = Vec::new();
        let updates = w.conflict.as_ref().and_then(|c| c.update.as_ref());
        if updates.is_some() || matches!(w.kind, WriteKind::Update(_) | WriteKind::Merge(..)) {
            keyed.extend(&table.rows.primary_key);
            for i in table.indexes.iter().filter(|i| i.unique) {
                keyed.extend(&i.columns);
            }
        }
        let named = w.conflict.as_ref().and_then(|c| c.arbiters.as_deref());
        let own = |id: &u32| match (&table.part, id) {
            (Some(part), 1..) if u64::from(part.parent) == w.table.id => part.index(*id),
            _ => Some(*id),
        };
        let arbiters = named.map(|ids| ids.iter().filter_map(own).collect());
        let from = watch.refers.len();
        watch.add(st, table, columns).await?;
        let at_hand = match table.groups() {
            [group] => st.txn.at_hand(*group),
            _ => None,
        };
        let at = match at_hand {
            Some(at) => at,
            None => {
                let beside = || st.data.lock_key_of(table.def.id);
                let all = Box::pin(st.txn.at_all(table.groups(), beside));
                st.stop.unless(pin!(all)).await?
            }
        };
        Ok(Leaf {
            table,
            at,
            keyed,
            refers: from..watch.refers.len(),
            arbiters,
        })
    }
}

impl<'a> Target<'a> {
    #[inline]
    fn leaf(&self) -> &Leaf<'a> {
        &self.leaves[self.on]
    }

    /// The table that the row at hand is in.
    #[inline]
    pub(super) fn table(&self) -> &'a Table {
        self.leaf().table
    }

    pub(super) fn keyed(&self) -> &[usize] {
        &self.leaf().keyed
    }

    /// The foreign keys of the row at hand.
    pub(super) fn refers(&self) -> Range<usize> {
        self.leaf().refers.clone()
    }

    pub(super) fn named_arbiters(&self) -> Option<&[u32]> {
        self.leaf().arbiters.as_deref()
    }

    /// The place of the leaf that `key` is of.
    fn leaf_of(&self, key: &[u8]) -> usize {
        let Some(id) = key::table_of(key).filter(|_| self.leaves.len() > 1) else {
            return 0;
        };
        let is = |l: &Leaf<'_>| l.table.def.id == id;
        self.leaves.iter().position(is).unwrap_or(self.on)
    }

    /// The table that `key`, of a row or an entry of an index, is of.
    pub(super) fn table_of(&self, key: &[u8]) -> &'a Table {
        self.leaves[self.leaf_of(key)].table
    }

    /// Whether `key` is a row's, not an index entry's.
    pub(super) fn is_row(&self, key: &[u8]) -> bool {
        index_of(key) == self.table_of(key).rows.heap
    }

    /// The rows of the group that has `key`.
    pub(super) fn at(&self, key: &[u8]) -> &At<'a> {
        &self.leaves[self.leaf_of(key)].at
    }

    /// The row at hand is that of `key` from now on.
    pub(super) fn turn_to(&mut self, key: &[u8]) {
        self.on = self.leaf_of(key);
    }

    /// Which partition has `row`, unless the table is not divided.
    fn part_of(&self, value: impl Fn(usize) -> Datum) -> Result<Option<usize>> {
        let Some(by) = self.root.def.divided.as_deref() else {
            return Ok(None);
        };
        let values: Vec<Datum> = by.columns.iter().map(|c| value(*c)).collect();
        match by.shares.find(hash(&values)?) {
            Some(at) => Ok(Some(at)),
            None => Err(self.nowhere(by, &values)),
        }
    }

    #[cold]
    fn nowhere(&self, by: &Division, values: &[Datum]) -> Failure {
        let def = &self.root.def;
        let names = by
            .columns
            .iter()
            .map(|c| quote_ident(&def.columns[*c].name));
        let names: Vec<String> = names.collect();
        let values = values.iter().map(|v| self.shown_value(v));
        let values: Vec<String> = values.collect();
        let error = SqlError::new(
            SqlState::CHECK_VIOLATION,
            format!("no partition of relation \"{}\" found for row", def.name),
        );
        let error = error.with_detail(format!(
            "Partition key of the failing row contains ({}) = ({}).",
            names.join(", "),
            values.join(", ")
        ));
        Violation {
            error,
            schema: def.schema.clone(),
            table: def.name.clone(),
            column: None,
            constraint: None,
        }
        .into()
    }

    /// The leaf that partition `at` is, which it is from now on if it was none.
    async fn entered(&mut self, at: usize) -> Result<usize> {
        match self.parts[at] {
            Some(leaf) => Ok(leaf as usize),
            // In its own room: the state of every write would be larger by it.
            None => Box::pin(self.enter(at)).await,
        }
    }

    /// Makes partition `at` a leaf.
    async fn enter(&mut self, at: usize) -> Result<usize> {
        let divided = self.root.def.divided.as_deref();
        let id = divided.and_then(|d| d.parts.get(at));
        let part = id.and_then(|id| self.st.catalog.by_id(*id));
        let part = part.ok_or_else(|| corrupt("a partition that the catalog lacks"))?;
        let id = part.def.id;
        if !self.st.locked.writes(id.into()) {
            let (st, of) = (self.st, (id, part.group));
            let version = st.catalog.committed();
            let lock = st.data.lock_part(&st.txn, of, LockMode::Share, version);
            if !st.stop.unless(pin!(lock)).await? {
                return Err(st.course.is_outdated());
            }
        }
        let columns = (self.gives, self.takes);
        let new = Leaf::new(self.st, self.write, part, columns, &mut self.watch).await?;
        self.one_group &= self.leaves.iter().all(|l| l.table.group == part.group);
        self.leaves.push(new);
        let leaf = self.leaves.len() - 1;
        self.parts[at] = Some(leaf as u32);
        Ok(leaf)
    }

    /// Makes all partitions leaves, for rows that come where nothing may be waited for.
    pub(crate) async fn enter_all(&mut self) -> Result<()> {
        for at in 0..self.parts.len() {
            self.entered(at).await?;
        }
        Ok(())
    }

    /// Whether each row is to [find its place](Target::find_place) first.
    pub(crate) fn is_divided(&self) -> bool {
        self.root.is_divided()
    }

    /// Finds where the row of the source `row` is and goes, for [`add`](Target::add), in a divided
    /// table.
    pub(crate) async fn find_place(&mut self, row: &[Datum]) -> Result<()> {
        let first = self.root.rows.columns.len() + self.write.beside.len();
        let was = |c: usize| row[c].clone();
        let becomes = |columns: &[usize]| {
            self.part_of(|c| {
                let set = columns.iter().rposition(|s| *s == c);
                set.map_or_else(|| was(c), |i| row[first + i].clone())
            })
        };
        let (from, to) = match &self.write.kind {
            WriteKind::Update(columns) => (self.part_of(was), Some(becomes(columns))),
            WriteKind::Merge(columns, _) => match self.action(&row[..first]) {
                Some(Action::Insert) => (becomes(columns), None),
                Some(Action::Update) => (self.part_of(was), Some(becomes(columns))),
                _ => (self.part_of(was), None),
            },
            _ => (self.part_of(was), None),
        };
        self.place = Place::default();
        for (part, is_new) in [(Some(from), false), (to, true)] {
            let Some(part) = part else {
                continue;
            };
            match part {
                Ok(at) => {
                    let leaf = self.entered(at.unwrap_or_default()).await?;
                    self.place.to = leaf;
                    if !is_new {
                        self.place.from = leaf;
                    }
                }
                Err(e) => {
                    self.place.refused = Some(e);
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    /// The leaf of `row`, a whole one of the table, of those there are.
    pub(super) fn leaf_for(&self, row: &[Datum]) -> Result<usize> {
        match self.part_of(|c| row[c].clone())? {
            None => Ok(0),
            Some(at) => {
                let leaf = self.parts[at].map(|leaf| leaf as usize);
                Ok(leaf.ok_or_else(|| corrupt("a row of a partition that was not looked at"))?)
            }
        }
    }

    /// The leaf of `row`, a whole one of the table; none if it has none.
    pub(super) async fn leaf_or_none(&mut self, row: &[Datum]) -> Result<Option<usize>> {
        if !self.is_divided() {
            return Ok(Some(0));
        }
        match self.part_of(|c| row[c].clone()) {
            Ok(Some(at)) => Ok(Some(self.entered(at).await?)),
            _ => Ok(None),
        }
    }

    /// `ExecPartitionCheck`: a partition that a statement names has no rows of the others.
    #[inline]
    pub(super) fn check_share(&self, row: &[Datum]) -> Result<()> {
        if self.within.is_none() || self.is_within(row)? {
            return Ok(());
        }
        Err(self.is_elsewhere(row))
    }

    #[cold]
    fn is_elsewhere(&self, row: &[Datum]) -> Failure {
        let def = &self.root.def;
        let error = SqlError::new(
            SqlState::CHECK_VIOLATION,
            format!(
                "new row for relation \"{}\" violates partition constraint",
                def.name
            ),
        );
        Violation {
            error: error.with_detail(format!("Failing row contains {}.", self.shown(row))),
            schema: def.schema.clone(),
            table: def.name.clone(),
            column: None,
            constraint: None,
        }
        .into()
    }

    /// Whether `row` may be in the table named, if that is a partition.
    pub(super) fn is_within(&self, row: &[Datum]) -> Result<bool> {
        let Some(Within { by, share }) = &self.within else {
            return Ok(true);
        };
        let hash = hash(by.columns.iter().map(|c| &row[*c]))?;
        Ok(share.has(hash))
    }

    /// Runs `ops` from `from` on as far as they go at once ([`pscale_store::Txn::run_rows`]), which
    /// may read files: those of one group after those of another.
    pub(super) async fn ask(
        &self,
        ops: &RowOps,
        from: usize,
    ) -> Result<(usize, std::result::Result<(), StoreError>)> {
        if from >= ops.len() {
            return Ok((from, Ok(())));
        }
        self.st.course.has_written();
        if self.one_group {
            let at = &self.leaves[0].at;
            let ran = at.run_rows(self.st.view, ops, from);
            let ran = async { Ok::<_, Failure>(ran.await) };
            return self.st.stop.unless(pin!(ran)).await;
        }
        let mut done = from;
        while done < ops.len() {
            let group = |at: usize| self.table_of(ops.get(at).key()).group;
            let own = group(done);
            let end = (done..ops.len()).find(|at| group(*at) != own);
            let end = end.unwrap_or(ops.len());
            let mut some = RowOps::default();
            (done..end).for_each(|at| some.push(ops.get(at)));
            let at = self.at(ops.get(done).key());
            let ran = at.run_rows(self.st.view, &some, 0);
            let ran = async { Ok::<_, Failure>(ran.await) };
            let (n, r) = self.st.stop.unless(pin!(ran)).await?;
            done += n;
            if done < end || r.is_err() {
                return Ok((done, r));
            }
        }
        Ok((done, Ok(())))
    }
}
