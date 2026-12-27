//! A table as the catalog has it.

use std::collections::BTreeSet;
use std::sync::Arc;

use pscale_exec::plan::TableRef;
use pscale_sql::foreign::ForeignKey;
use pscale_sql::search::SearchIndex;
use pscale_sql::{ColumnDef, IndexDef, TableDef};
use pscale_store::Txn;

use crate::divide::Part;
use crate::snapshot::Snapshot;
use crate::stored::{At, corrupt};
use crate::{Database, Error};

/// A table with what the planner need not know.
#[derive(Debug, PartialEq)]
pub struct Table {
    /// What plans are made from: without the indexes that the reader's snapshot is older than.
    pub def: Arc<TableDef>,
    /// Its columns and key, for the executor and for encoding rows.
    pub rows: TableRef,
    /// The name of its primary key, unless it is keyed by the hidden row id.
    pub primary_key_name: Option<String>,
    /// The id of its primary key, likewise.
    pub primary_key_id: Option<u32>,
    /// Every index, all of which a writer keeps up to date.
    pub indexes: Vec<IndexDef>,
    /// Those of them that lack entries: nobody finds rows by one.
    pub unready: BTreeSet<u32>,
    /// Every search index, which the search service keeps up to date.
    pub searches: Vec<SearchIndex>,
    /// The names of those of its indexes that a `UNIQUE` constraint made.
    pub unique_constraints: BTreeSet<String>,
    /// Its foreign keys.
    pub foreign: Vec<Arc<ForeignKey>>,
    /// Those that refer to it, its own among them.
    pub referred: Vec<Arc<ForeignKey>>,
    /// The group that its rows, its indexes and its lock are in.
    pub group: u64,
    /// If its rows have a copy in every group (decision OQ-103), those groups, `group` first; else nothing.
    pub copies: Arc<[u64]>,
    /// What makes it a partition, if it is one.
    pub part: Option<Part>,
}

impl Table {
    /// Whether it says nothing that plans are not to know.
    pub(crate) fn is_plain(&self) -> bool {
        // The definition has the same indexes, or some of them, and `rows` the same number and values.
        self.def.short.is_none()
            && matches!(self.def.heap, 0 | TableRef::DIVIDED)
            && self.indexes.iter().all(|i| i.moved == 0)
            && self.searches.iter().all(|i| i.moved == 0)
    }

    /// The same without where its rows and the entries of its indexes lie, and what those rows lack that are
    /// from before a column. Databases whose tables differ in that alone have one table that is this.
    pub(crate) fn to_plain(&self) -> Table {
        let heap = match self.is_divided() {
            true => TableRef::DIVIDED,
            false => 0,
        };
        let indexes = |all: &[IndexDef]| {
            let plain = |i: &IndexDef| IndexDef {
                moved: 0,
                ..i.clone()
            };
            all.iter().map(plain).collect()
        };
        let searches = |all: &[SearchIndex]| {
            let plain = |i: &SearchIndex| SearchIndex {
                moved: 0,
                ..i.clone()
            };
            all.iter().map(plain).collect()
        };
        Table {
            def: Arc::new(TableDef {
                indexes: indexes(&self.def.indexes),
                searches: searches(&self.def.searches),
                short: None,
                heap,
                ..(*self.def).clone()
            }),
            rows: TableRef {
                short: None,
                heap,
                ..self.rows.clone()
            },
            primary_key_name: self.primary_key_name.clone(),
            primary_key_id: self.primary_key_id,
            indexes: indexes(&self.indexes),
            unready: self.unready.clone(),
            searches: searches(&self.searches),
            unique_constraints: self.unique_constraints.clone(),
            foreign: self.foreign.clone(),
            referred: self.referred.clone(),
            group: self.group,
            copies: Arc::clone(&self.copies),
            part: self.part.clone(),
        }
    }

    /// Its indexes that have an entry for every row.
    pub fn ready_indexes(&self) -> impl Iterator<Item = &IndexDef> {
        self.indexes
            .iter()
            .filter(|i| !self.unready.contains(&i.id))
    }

    /// The groups that a write of its rows goes to: all that have a copy, or its own.
    pub fn groups(&self) -> &[u64] {
        match self.copies.is_empty() {
            true => std::slice::from_ref(&self.group),
            false => &self.copies,
        }
    }

    /// Where a row of it is looked for beside what lies in `group`: there, if that has a copy.
    pub fn group_near(&self, group: u64) -> u64 {
        match self.copies.contains(&group) {
            true => group,
            false => self.group,
        }
    }

    /// Whether its key is the hidden row id. The rows of a partition may have the key of its parent, and nobody
    /// have said that it is the partition's too: `ALTER TABLE ONLY`.
    pub fn has_row_id(&self) -> bool {
        let key = self.rows.primary_key.first();
        key.is_none_or(|c| self.def.columns[*c].is_hidden())
    }

    /// Whether a constraint of it is called `name`.
    pub fn has_constraint(&self, name: &str) -> bool {
        self.primary_key_name.as_deref() == Some(name)
            || self.unique_constraints.contains(name)
            || self.def.checks.iter().any(|c| c.name == name)
            || self.foreign.iter().any(|k| k.name == name)
    }

    /// The place of the hidden row id among its columns, if it has one: the last when the table was
    /// made.
    pub fn row_id(&self) -> Option<usize> {
        let key = self.rows.primary_key.first();
        key.copied().filter(|_| self.has_row_id())
    }

    /// The number of the column at `ordinal` (`attnum`), from 1 on: a row id has none.
    pub fn attnum(&self, ordinal: usize) -> i16 {
        let row_ids = { self.def.columns[..ordinal].iter() }.filter(|c| c.was_row_id());
        let own = self.row_id().is_some_and(|id| id < ordinal);
        (ordinal + 1 - usize::from(own) - row_ids.count()) as i16
    }

    /// The columns that a statement can name or once could, with their ordinals: all but the row
    /// id. A dropped one keeps its place, and has no name.
    pub fn attributes(&self) -> impl Iterator<Item = (usize, &ColumnDef)> {
        let (id, all) = (self.row_id(), self.def.columns.iter().enumerate());
        all.filter(move |(i, c)| Some(*i) != id && !c.was_row_id())
    }
}

impl Database {
    /// Table `id` as the newest catalog and this transaction have it.
    pub(crate) async fn table(&self, txn: &Txn, id: u32) -> Result<Table, Error> {
        let one = Snapshot::load(txn, self, At::Latest, Some(id), 0).await?;
        one.into_table(id).ok_or_else(corrupt)
    }
}
