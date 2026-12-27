//! What goes from the node of a statement to those that run a fragment of its plan, and back.

use std::ops::Range;
use std::sync::Arc;

use bytes::Bytes;
use pscale_catalog::{Part, Snapshot, Table};
use pscale_exec::batch::{Batch, code as rows};
use pscale_exec::divide::Share;
use pscale_exec::plan::{PhysicalPlan, TableRef, code};
use pscale_exec::types::Field;
use pscale_exec::{ExecError, SqlState};
use pscale_sql::{Division, IndexDef, Place, TableDef};
use pscale_txn::wire::{Wire, put_bytes, take_bytes};

/// Which fragments this node sends and runs: a change of what is said here is a new one, and so is one of the
/// code of plans.
pub(super) const VERSION: u32 = (code::VERSION << 16) | 2;

/// How a fragment is to run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct How {
    /// The most memory it may take.
    pub(crate) memory: usize,
    /// `max_parallel_workers_per_gather`.
    pub(crate) helpers: usize,
    /// `enable_indexonlyscan`.
    pub(crate) covered: bool,
    /// The transaction is serializable.
    pub(crate) serializable: bool,
}

/// A table with what is said of it.
pub(crate) enum Known<'a> {
    /// All of its rows are in the group.
    Whole(&'a Table),
    /// Those of some of its partitions are.
    Divided(&'a Table, &'a Division),
}

/// The start of what is said to the node that leads `group`: all but the plan.
pub(super) fn begin(how: How, tables: &[Known<'_>], group: u64, catalog: &Snapshot) -> Vec<u8> {
    let mut out = Vec::with_capacity(512);
    how.memory.put(&mut out);
    how.helpers.put(&mut out);
    how.covered.put(&mut out);
    how.serializable.put(&mut out);
    tables.len().put(&mut out);
    for t in tables {
        match t {
            Known::Whole(t) => {
                false.put(&mut out);
                put_table(t, &mut out);
            }
            Known::Divided(t, by) => {
                true.put(&mut out);
                put_table(t, &mut out);
                put_division(by, group, catalog, &mut out);
            }
        }
    }
    out
}

/// Where the rows of `t` and the entries of its indexes are: the plan leaves that to the catalog.
fn put_table(t: &Table, out: &mut Vec<u8>) {
    code::encode_table(&t.rows, out);
    t.indexes.len().put(out);
    for i in &t.indexes {
        i.id.put(out);
        i.moved.put(out);
    }
}

/// How a table is divided, and those of its partitions that are in `group`.
fn put_division(by: &Division, group: u64, catalog: &Snapshot, out: &mut Vec<u8>) {
    by.columns.len().put(out);
    by.columns.iter().for_each(|c| c.put(out));
    by.parts.len().put(out);
    for (id, share) in by.parts.iter().zip(by.shares.all()) {
        id.put(out);
        share.modulus.put(out);
        share.remainder.put(out);
        let own = catalog.by_id(*id).filter(|t| t.group == group);
        let own = own.and_then(|t| Some((t, t.part.as_ref()?)));
        own.is_some().put(out);
        if let Some((t, part)) = own {
            put_table(t, out);
            part.indexes.len().put(out);
            part.indexes.iter().for_each(|i| i.put(out));
        }
    }
}

/// What [`begin`] and a plan after it say.
pub(super) struct Told {
    pub(super) how: How,
    /// The tables that the plan reads and their partitions that are here.
    pub(super) catalog: Snapshot,
    pub(super) plan: PhysicalPlan,
}

/// None if `said` is none of this [`VERSION`].
pub(super) fn read(mut said: &[u8]) -> Option<Told> {
    let b = &mut said;
    let how = How {
        memory: Wire::take(b)?,
        helpers: Wire::take(b)?,
        covered: Wire::take(b)?,
        serializable: Wire::take(b)?,
    };
    let mut tables = Vec::new();
    for _ in 0..usize::take(b)? {
        let is_divided = bool::take(b)?;
        let (rows, indexes) = take_table(b)?;
        let by = match is_divided {
            true => Some(take_division(b, u32::try_from(rows.id).ok()?, &mut tables)?),
            false => None,
        };
        tables.push(table(rows, indexes, by, None)?);
    }
    let plan = code::decode(b)?;
    Some(Told {
        how,
        catalog: Snapshot::of(1, tables),
        plan,
    })
}

/// What [`put_table`] says.
fn take_table(b: &mut &[u8]) -> Option<(TableRef, Vec<IndexDef>)> {
    let rows = code::decode_table(b)?;
    let mut indexes = Vec::new();
    for _ in 0..usize::take(b)? {
        indexes.push(IndexDef {
            id: Wire::take(b)?,
            name: String::new(),
            columns: Vec::new(),
            classes: Vec::new(),
            unique: false,
            moved: Wire::take(b)?,
        });
    }
    Some((rows, indexes))
}

/// Adds the partitions of `parent` that are here to `tables`.
fn take_division(b: &mut &[u8], parent: u32, tables: &mut Vec<Table>) -> Option<Arc<Division>> {
    let columns = (0..usize::take(b)?).map(|_| usize::take(b));
    let columns = columns.collect::<Option<Vec<_>>>()?;
    let mut parts = Vec::new();
    for _ in 0..usize::take(b)? {
        let id = u32::take(b)?;
        let share = Share {
            modulus: Wire::take(b)?,
            remainder: Wire::take(b)?,
        };
        if share.remainder >= share.modulus {
            return None;
        }
        parts.push((share, id));
        if bool::take(b)? {
            let (rows, own) = take_table(b)?;
            let indexes = (0..usize::take(b)?).map(|_| Wire::take(b));
            let part = Part {
                parent,
                share,
                indexes: indexes.collect::<Option<_>>()?,
            };
            tables.push(table(rows, own, None, Some(part))?);
        }
    }
    Some(Arc::new(Division::new(columns, parts)))
}

/// What a reader of rows asks of a table, and nothing else.
pub(super) fn table(
    rows: TableRef,
    indexes: Vec<IndexDef>,
    divided: Option<Arc<Division>>,
    part: Option<Part>,
) -> Option<Table> {
    let def = TableDef {
        id: u32::try_from(rows.id).ok()?,
        schema: String::new(),
        name: String::new(),
        columns: Vec::new(),
        primary_key: Some(rows.primary_key.clone()),
        indexes: Vec::new(),
        searches: Vec::new(),
        checks: Vec::new(),
        rows: None,
        short: rows.short.clone(),
        heap: rows.heap,
        divided,
        made: None,
        place: Place::Home,
    };
    Some(Table {
        def: Arc::new(def),
        rows,
        primary_key_name: None,
        primary_key_id: None,
        indexes,
        unready: Default::default(),
        searches: Vec::new(),
        unique_constraints: Default::default(),
        foreign: Vec::new(),
        referred: Vec::new(),
        group: 0,
        copies: Arc::default(),
        part,
    })
}

/// The bytes before an item: how many follow.
const LEN: usize = 4;
/// The kinds of items, a byte each.
const ROWS: u8 = 0;
const FAILED: u8 = 1;

/// Writes one item of what a fragment gives.
fn put_item(out: &mut Vec<u8>, kind: u8, write: impl FnOnce(&mut Vec<u8>)) {
    let at = out.len();
    out.extend_from_slice(&[0; LEN]);
    out.push(kind);
    write(out);
    // A batch has some thousand rows, none of which is so long.
    let len = (out.len() - at - LEN) as u32;
    out[at..at + LEN].copy_from_slice(&len.to_le_bytes());
}

pub(super) fn put_rows(batch: &Batch, out: &mut Vec<u8>) {
    put_item(out, ROWS, |out| rows::put(batch, out));
}

pub(super) fn put_error(e: &ExecError, out: &mut Vec<u8>) {
    put_item(out, FAILED, |out| {
        put_bytes(e.state.code().as_bytes(), out);
        put_bytes(e.message.as_bytes(), out);
        for more in [e.detail.as_deref(), e.hint.as_deref(), e.context.as_deref()] {
            more.is_some().put(out);
            if let Some(more) = more {
                put_bytes(more.as_bytes(), out);
            }
        }
    });
}

fn take_text(b: &mut &[u8]) -> Option<String> {
    String::from_utf8(take_bytes(b)?.to_vec()).ok()
}

fn take_error(b: &mut &[u8]) -> Option<ExecError> {
    let state = SqlState::of_code(&take_text(b)?);
    let mut e = ExecError::new(state, take_text(b)?);
    let mut more = || match bool::take(b)? {
        true => take_text(b).map(Some),
        false => Some(None),
    };
    e.detail = more()?.map(Into::into);
    e.hint = more()?.map(Into::into);
    e.context = more()?.map(Into::into);
    Some(e)
}

/// What a fragment gave, as it comes: an item may be in several chunks.
#[derive(Default)]
pub(super) struct Came {
    chunk: Bytes,
    /// The start of an item whose rest is in later ones.
    start: Vec<u8>,
}

/// One item.
#[derive(Debug)]
pub(super) enum Item {
    Rows(Batch),
    Failed(ExecError),
    /// It is none.
    Damaged,
}

impl Came {
    /// The bytes that it holds.
    pub(super) fn bytes(&self) -> usize {
        self.chunk.len() + self.start.capacity()
    }

    /// Whether all that came was taken.
    pub(super) fn is_done(&self) -> bool {
        self.chunk.is_empty() && self.start.is_empty()
    }

    /// One more chunk, once [`Self::take`] gave all that was whole.
    pub(super) fn add(&mut self, chunk: Bytes) {
        if self.start.is_empty() && !self.chunk.is_empty() {
            self.start = self.chunk.to_vec();
        } else {
            self.start.extend_from_slice(&self.chunk);
        }
        self.chunk = chunk;
        // Moves what completes the item that has begun.
        while !self.start.is_empty() && !self.chunk.is_empty() {
            let wants = item(&self.start).end.saturating_sub(self.start.len());
            if wants == 0 {
                break;
            }
            let some = self.chunk.split_to(wants.min(self.chunk.len()));
            self.start.extend_from_slice(&some);
        }
    }

    /// The next item of columns with the types of `schema`; none if it is not all there.
    pub(super) fn take(&mut self, schema: &[Field]) -> Option<Item> {
        let from = match self.start.is_empty() {
            true => &self.chunk[..],
            false => &self.start[..],
        };
        let at = item(from);
        let said = from.get(at.clone()).filter(|s| !s.is_empty())?;
        let read = |mut said: &[u8]| {
            let kind = u8::take(&mut said)?;
            let item = match kind {
                ROWS => Item::Rows(rows::take(&mut said, schema)?),
                FAILED => Item::Failed(take_error(&mut said)?),
                _ => return None,
            };
            said.is_empty().then_some(item)
        };
        let item = read(said).unwrap_or(Item::Damaged);
        match self.start.is_empty() {
            true => drop(self.chunk.split_to(at.end)),
            false => self.start = Vec::new(),
        }
        Some(item)
    }
}

/// Where the item that `bytes` begin with is, but for its length; no more than that if this is not known yet.
fn item(bytes: &[u8]) -> Range<usize> {
    match bytes.first_chunk::<LEN>() {
        // One of no bytes is damaged, and has to end for all that.
        Some(len) => LEN..LEN + (u32::from_le_bytes(*len) as usize).max(1),
        None => LEN..LEN,
    }
}
