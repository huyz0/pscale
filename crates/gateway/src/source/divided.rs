//! Reads of a table whose rows are those of its partitions (decision OQ-102): each is read as the table
//! that it is, and what comes is put together, one partition after another or, where the order of an index
//! counts, by their keys.

mod merged;

use self::merged::Merged;

use std::cmp::Ordering;
use std::ops::Range;

use pscale_catalog::{Table, key};
use pscale_exec::Result;
use pscale_exec::batch::Column;
use pscale_exec::divide::hash;
use pscale_exec::memory::Reservation;
use pscale_exec::ops::{Found, KeyEnd, RowCursor, TableSource, ToLock};
use pscale_exec::plan::{IndexRef, RowLock, TableRef};
use pscale_exec::row::Decoder;
use pscale_exec::types::Datum;
use pscale_sql::Division;

use super::{Cursor, Reader, corrupt};

/// Rows that are taken of a partition together where several are merged: few first, as the reader may
/// stop soon.
const FIRST: usize = 4;
const MOST: usize = 64;

/// So many bytes of them end such a batch.
const BYTES: usize = 32 << 10;

/// How many partitions are asked whether an index finds many of their rows: they are divided by a hash, so
/// they are like each other.
const ASKED: usize = 3;

/// A table and its division.
struct Of<'r> {
    reader: &'r Reader,
    table: &'r Table,
    by: &'r Division,
}

impl<'r> Of<'r> {
    fn new(reader: &'r Reader, table: &TableRef) -> Result<Of<'r>> {
        let of = Of::find(reader, table);
        of.ok_or_else(|| corrupt("a divided table that the catalog lacks"))
    }

    fn find(reader: &'r Reader, table: &TableRef) -> Option<Of<'r>> {
        let table = reader.catalog.by_id(u32::try_from(table.id).ok()?)?;
        let by = table.def.divided.as_deref()?;
        Some(Of { reader, table, by })
    }

    /// Whether the partition at `at` is for the reader to read.
    fn is_here(&self, at: usize) -> bool {
        !self.reader.is_elsewhere(self.by.parts[at].into())
    }

    /// The partition at `at`.
    fn part(&self, at: usize) -> Result<&'r Table> {
        let part = self.reader.catalog.by_id(self.by.parts[at]);
        part.map(AsRef::as_ref)
            .ok_or_else(|| corrupt("a partition that the catalog lacks"))
    }

    /// `index` as the partition `part` has it.
    fn index(&self, index: &IndexRef, part: &Table) -> Result<IndexRef> {
        let id = match u32::try_from(index.id) {
            Ok(0) => Some(0),
            Ok(id) => part.part.as_ref().and_then(|p| p.index(id)),
            Err(_) => None,
        };
        let id = id.ok_or_else(|| corrupt("a partition lacks an index"))?;
        Ok(IndexRef {
            id: id.into(),
            ..index.clone()
        })
    }

    /// Where the columns of the partition key are in `columns`, if all are.
    fn places(&self, columns: &[usize]) -> Option<Vec<usize>> {
        let at = |c: &usize| columns.iter().position(|o| o == c);
        self.by.columns.iter().map(at).collect()
    }

    /// Which partition has the rows with `values` at `places`, if any does.
    fn holder(&self, places: &[usize], values: &[Datum]) -> Result<Option<usize>> {
        Ok(self
            .by
            .shares
            .find(hash(places.iter().map(|p| &values[*p]))?))
    }

    /// The rows that `read` finds in each of the partitions `of`.
    fn all(
        &self,
        of: impl Iterator<Item = usize>,
        index: Option<&IndexRef>,
        read: impl Fn(usize, &TableRef, &IndexRef) -> Result<Cursor>,
    ) -> Result<Cursor> {
        let none = IndexRef {
            id: 0,
            name: String::new(),
            columns: Vec::new(),
            unique: false,
        };
        let one = |at: usize| {
            let part = self.part(at)?;
            let index = index.map(|i| self.index(i, part)).transpose()?;
            let index = index.unwrap_or_else(|| none.clone());
            Ok(Piece {
                rows: read(at, &part.rows, &index)?,
                of: part.def.id,
                index: index.id,
            })
        };
        let mut pieces = of
            .filter(|at| self.is_here(*at))
            .map(one)
            .collect::<Result<Vec<_>>>()?;
        if pieces.len() == 1 {
            return Ok(pieces.remove(0).rows);
        }
        Ok(Box::new(Divided {
            pieces,
            at: 0,
            merged: None,
            held: Some(self.reader.budget.reservation()),
        }))
    }
}

/// [`TableSource::part`].
pub(super) fn part(
    reader: &Reader,
    table: &TableRef,
    held: &dyn Fn(&[usize]) -> Option<Vec<Datum>>,
    indexes: &mut [&mut IndexRef],
) -> Result<Option<TableRef>> {
    // The rows that a write returns, say, are read as the table's too.
    let Some(of) = Of::find(reader, table) else {
        return Ok(None);
    };
    let Some(values) = held(&of.by.columns) else {
        return Ok(None);
    };
    // Without a partition for them the table is read as if nothing were held, and has no such rows.
    let Some(at) = of.by.shares.find(hash(&values)?) else {
        return Ok(None);
    };
    let id = of.by.parts[at].into();
    if reader.is_elsewhere(id) {
        // Read as a partition, of which nothing is found.
        let table = table.clone();
        return Ok(Some(TableRef {
            id,
            heap: 0,
            ..table
        }));
    }
    let part = of.part(at)?;
    for i in indexes {
        **i = of.index(i, part)?;
    }
    Ok(Some(part.rows.clone()))
}

/// [`TableSource::scan`].
pub(super) fn scan(reader: &Reader, table: &TableRef) -> Result<Cursor> {
    let of = Of::new(reader, table)?;
    of.all(0..of.by.parts.len(), None, |_, t, _| reader.scan(t))
}

/// [`TableSource::get`].
pub(super) fn get(
    reader: &Reader,
    table: &TableRef,
    values: &[Datum],
    row: &mut Vec<u8>,
) -> Result<bool> {
    let of = Of::new(reader, table)?;
    if let Some(places) = of.places(&table.primary_key) {
        return match of.holder(&places, values)? {
            Some(at) if of.is_here(at) => reader.get(&of.part(at)?.rows, values, row),
            _ => Ok(false),
        };
    }
    for at in (0..of.by.parts.len()).filter(|at| of.is_here(*at)) {
        if reader.get(&of.part(at)?.rows, values, row)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// [`TableSource::probe`]: a partition is asked for the keys that its rows may have.
pub(super) fn probe(
    reader: &Reader,
    table: &TableRef,
    index: &IndexRef,
    keys: &[Vec<Datum>],
) -> Result<Cursor> {
    let of = Of::new(reader, table)?;
    let count = of.by.parts.len();
    let len = keys.first().map_or(0, Vec::len);
    let Some(places) = of.places(&index.columns[..len]) else {
        return of.all(0..count, Some(index), |_, t, i| reader.probe(t, i, keys));
    };
    let mut own: Vec<Vec<Vec<Datum>>> = vec![Vec::new(); count];
    for k in keys {
        if let Some(at) = of.holder(&places, k)? {
            own[at].push(k.clone());
        }
    }
    let some = (0..count).filter(|at| !own[*at].is_empty());
    of.all(some, Some(index), |at, t, i| reader.probe(t, i, &own[at]))
}

/// [`TableSource::range`].
pub(super) fn range(
    reader: &Reader,
    table: &TableRef,
    index: &IndexRef,
    (lo, hi): (Option<KeyEnd<'_>>, Option<KeyEnd<'_>>),
) -> Result<Cursor> {
    let of = Of::new(reader, table)?;
    // The first columns that have one value each.
    let same = values(lo)
        .iter()
        .zip(values(hi))
        .take_while(|(l, h)| l == h);
    let same = same.count();
    let read = |_, t: &TableRef, i: &IndexRef| reader.range(t, i, lo, hi);
    match of.places(&index.columns[..same]) {
        Some(places) => {
            let one = of.holder(&places, values(lo))?;
            of.all(one.into_iter(), Some(index), read)
        }
        None => of.all(0..of.by.parts.len(), Some(index), read),
    }
}

/// The values of an end of a range.
fn values(end: Option<KeyEnd<'_>>) -> &[Datum] {
    end.map_or(&[], |e| e.values)
}

/// [`TableSource::lock`]: each row where it is. The key is followed by the columns of the partition key
/// that it lacks.
pub(super) fn lock(reader: &Reader, of: ToLock<'_>, want: usize) -> Result<Vec<Found>> {
    let ToLock {
        lock,
        columns,
        rows,
    } = of;
    let at = Of::new(reader, &lock.table)?;
    let places = at.places(&keyed(&at.table.rows, at.by));
    let places = places.ok_or_else(|| corrupt("a lock lacks the partition key"))?;
    let key_of = |row: &u32| {
        let value = |c: &usize| columns[*c].datum(*row as usize);
        let values: Vec<Datum> = lock.key.iter().map(value).collect();
        let own = at.holder(&places, &values)?;
        own.ok_or_else(|| corrupt("a row that no partition has"))
    };
    let own = rows.iter().map(key_of).collect::<Result<Vec<_>>>()?;
    let ask = |part: usize, rows: &[u32], want: usize| {
        let lock = RowLock {
            table: at.part(part)?.rows.clone(),
            key: lock.key[..lock.table.primary_key.len()].to_vec(),
            ..lock.clone()
        };
        let of = ToLock {
            lock: &lock,
            columns,
            rows,
        };
        reader.lock(of, want)
    };
    let mut all: Vec<Found> = Vec::with_capacity(rows.len());
    if want < rows.len() {
        // One after another, as it may be enough before the last.
        let mut from = 0;
        let mut left = want;
        while from < rows.len() && left > 0 {
            let run = own[from..].iter().take_while(|p| **p == own[from]).count();
            let found = ask(own[from], &rows[from..from + run], left)?;
            left -= found
                .iter()
                .filter(|f| **f != Found::Gone)
                .count()
                .min(left);
            from += found.len();
            all.extend(found);
        }
        return Ok(all);
    }
    all.resize(rows.len(), Found::Gone);
    let mut parts = own.clone();
    parts.sort_unstable();
    parts.dedup();
    for part in parts {
        let places = own.iter().enumerate().filter(|(_, p)| **p == part);
        let places: Vec<usize> = places.map(|(i, _)| i).collect();
        let some: Vec<u32> = places.iter().map(|i| rows[*i]).collect();
        for (i, found) in places.iter().zip(ask(part, &some, usize::MAX)?) {
            all[*i] = found;
        }
    }
    Ok(all)
}

/// The columns by which a row of the divided table `rows` is locked: its primary key, and what that lacks
/// of the partition key.
fn keyed(rows: &TableRef, by: &Division) -> Vec<usize> {
    let mut key = rows.primary_key.clone();
    let lacks = by.columns.iter().filter(|c| !rows.primary_key.contains(c));
    key.extend(lacks);
    key
}

/// The partition of `table` that the row under `key` is in.
pub(super) fn holder<'r>(reader: &'r Reader, key: &[u8]) -> Result<&'r TableRef> {
    let part = key::table_of(key).and_then(|id| reader.catalog.by_id(id));
    let part = part.ok_or_else(|| corrupt("a row of a partition that the catalog lacks"))?;
    Ok(&part.rows)
}

/// The rows of one partition.
struct Piece {
    rows: Cursor,
    of: u32,
    index: u64,
}

/// The rows of several.
struct Divided {
    pieces: Vec<Piece>,
    /// The one that is read, if one is after another.
    at: usize,
    merged: Option<Merged>,
    /// For what is held to merge them.
    held: Option<Reservation>,
}

impl Divided {
    /// Those that are left, without what is done with.
    fn left(&mut self) -> &mut [Piece] {
        self.pieces.drain(..std::mem::take(&mut self.at));
        &mut self.pieces
    }
}

impl RowCursor for Divided {
    fn next_row(&mut self) -> Result<Option<&[u8]>> {
        if self.merged.is_none() {
            self.left();
        }
        if let Some(m) = &mut self.merged {
            return m.next(&mut self.pieces);
        }
        for p in &mut self.pieces {
            if let Some(row) = p.rows.next_row()? {
                return Ok(Some(row));
            }
            self.at += 1;
        }
        Ok(None)
    }

    fn rest(&mut self) {
        self.pieces.iter_mut().for_each(|p| p.rows.rest());
    }

    fn turn(&mut self) -> Result<()> {
        if let Some(m) = &mut self.merged {
            m.backward = true;
        }
        self.pieces.iter_mut().try_for_each(|p| p.rows.turn())
    }

    fn keep_order(&mut self, table: &TableRef, index: &IndexRef) -> Result<()> {
        if let Some(held) = self.held.take() {
            // An entry of an index that is not unique ends with the key.
            let key = table.primary_key.iter();
            let key = key.filter(|c| !index.unique && !index.columns.contains(*c));
            let columns: Vec<usize> = index.columns.iter().chain(key).copied().collect();
            self.merged = Some(Merged::new(table, columns, held)?);
        }
        Ok(())
    }

    fn expect(&mut self, rows: usize) {
        self.pieces.iter_mut().for_each(|p| p.rows.expect(rows));
    }

    fn is_broad(&mut self) -> Result<bool> {
        let (mut broad, mut asked) = (0, 0);
        for p in self.pieces.iter_mut().take(ASKED) {
            broad += usize::from(p.rows.is_broad()?);
            asked += 1;
        }
        Ok(2 * broad > asked)
    }

    fn has_more(&mut self, rows: usize) -> Result<bool> {
        for p in &mut self.pieces {
            if p.rows.has_more(rows)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn covers(&mut self, table: &TableRef, index: &IndexRef, wanted: &[bool]) -> bool {
        let mut wanted = wanted.to_vec();
        if let Some(m) = &self.merged {
            m.columns.iter().for_each(|c| wanted[*c] = true);
        }
        let mut all = true;
        for p in &mut self.pieces {
            let table = TableRef {
                id: p.of.into(),
                ..table.clone()
            };
            let index = IndexRef {
                id: p.index,
                ..index.clone()
            };
            all &= p.rows.covers(&table, &index, &wanted);
        }
        all
    }

    fn knows(&mut self, table: &TableRef, wanted: &[bool]) -> bool {
        let mut all = true;
        self.pieces
            .iter_mut()
            .for_each(|p| all &= p.rows.knows(table, wanted));
        all
    }

    fn lends(&self) -> bool {
        self.merged.is_none() && self.pieces.get(self.at).is_some_and(|p| p.rows.lends())
    }

    fn rows<'a>(&'a mut self, max: usize, rows: &mut Vec<&'a [u8]>) -> Result<()> {
        if max == 0 {
            return Ok(());
        }
        if self.merged.is_some() {
            rows.extend(self.next_row()?);
            return Ok(());
        }
        self.left();
        let before = rows.len();
        for p in &mut self.pieces {
            p.rows.rows(max, rows)?;
            if rows.len() > before {
                break;
            }
            self.at += 1;
        }
        Ok(())
    }

    fn split(&mut self) -> Result<Vec<Cursor>> {
        if self.merged.is_some() {
            return Ok(Vec::new());
        }
        let left = self.left();
        let Some(first) = left.first_mut() else {
            return Ok(Vec::new());
        };
        let mut parts = first.rows.split()?;
        parts.extend(self.pieces.drain(1..).map(|p| p.rows));
        Ok(parts)
    }
}
