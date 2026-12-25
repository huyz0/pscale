//! Rows made of index entries alone, for scans that read no column but the indexed ones and the
//! primary key's.

use pscale_exec::plan::{IndexRef, TableRef};
use pscale_exec::types::TypeKind;
use pscale_exec::{Result, row};

use crate::entry::own_columns;
use crate::key::{self, exact};

/// A column of a key.
#[derive(Clone, Copy, Debug)]
struct Part {
    kind: TypeKind,
    /// Which of the wanted columns it is.
    slot: Option<usize>,
}

/// Where a wanted column of the entry at hand lies.
#[derive(Clone, Copy, Debug, Default)]
struct Place {
    /// In the columns that tell where the row is, not among the indexed ones.
    own: bool,
    /// None if it is null.
    at: Option<(u32, u32)>,
}

/// How the rows of a table, as far as they are wanted, are made of the entries of one of its indexes.
#[derive(Clone, Debug)]
pub struct Covered {
    /// What a row begins with: the number of its columns, and the nulls, which all columns are that
    /// are not wanted.
    head: Vec<u8>,
    /// The entry's columns as far as they are read: the indexed ones and the primary key's.
    index: Vec<Part>,
    own: Vec<Part>,
    /// The wanted columns in the table's order, by ordinal, and where they lie.
    slots: Vec<(usize, TypeKind)>,
    /// Which of the columns that the index has beside each is, if one.
    beside: Vec<Option<usize>>,
    places: Vec<Place>,
}

impl Covered {
    /// For the `wanted` columns of `table`, a flag each; `None` if an entry of `index` does not hold them
    /// all, each as exactly as the row does.
    pub fn of(table: &TableRef, index: &IndexRef, wanted: &[bool]) -> Option<Covered> {
        Covered::beside(table, (&index.columns, &[]), wanted)
    }

    /// The same for an index over `columns` that has the values of `beside`, too, as rows have them:
    /// [`Covered::push_with`] is told these.
    pub fn beside(
        table: &TableRef,
        (columns, beside): (&[usize], &[usize]),
        wanted: &[bool],
    ) -> Option<Covered> {
        let slots: Vec<_> = (wanted.iter().zip(&table.columns).enumerate())
            .filter(|(_, (w, _))| **w)
            .map(|(i, (_, f))| (i, f.ty.kind))
            .collect();
        let has = |(c, _): &(usize, TypeKind)| beside.iter().position(|b| b == c);
        let beside: Vec<_> = slots.iter().map(has).collect();
        let holds = |c| columns.contains(c) || table.primary_key.contains(c);
        let mut each = slots.iter().zip(&beside);
        if !each.all(|((c, k), b)| b.is_some() || holds(c) && exact::is_exact(*k)) {
            return None;
        }
        let mut taken: Vec<_> = beside.iter().map(Option::is_some).collect();
        let mut parts = |columns: &[usize]| {
            let mut parts: Vec<_> = (columns.iter())
                .map(|c| {
                    let slot = slots.iter().position(|(s, _)| s == c);
                    let slot = slot.filter(|s| !std::mem::replace(&mut taken[*s], true));
                    let kind = table.columns[*c].ty.kind;
                    Part { kind, slot }
                })
                .collect();
            let read = parts.iter().rposition(|p| p.slot.is_some());
            parts.truncate(read.map_or(0, |i| i + 1));
            parts
        };
        let (index, own) = (parts(columns), parts(&table.primary_key));
        let mut head = Vec::new();
        row::begin(wanted, &mut head).ok()?;
        Some(Covered {
            head,
            index,
            own,
            places: vec![Place::default(); slots.len()],
            slots,
            beside,
        })
    }

    /// Whether it reads an entry.
    pub fn reads_entries(&self) -> bool {
        !(self.index.is_empty() && self.own.is_empty())
    }

    /// The row of every entry, if no column is wanted.
    pub fn same(&self) -> Option<&[u8]> {
        self.slots.is_empty().then_some(&self.head)
    }

    /// Appends the row of an entry to `out`, which may hold a part of it after an error.
    #[inline]
    pub fn push(&mut self, entry: &[u8], value: &[u8], out: &mut Vec<u8>) -> Result<()> {
        self.push_with(entry, value, out, |_, _| Ok(false))
    }

    /// The same for one of [`Covered::beside`]. `of` appends the value of the column with this number among
    /// those beside as a row has it, or says that it is null. `entry` is not read if they are all wanted.
    #[inline]
    pub fn push_with(
        &mut self,
        entry: &[u8],
        value: &[u8],
        out: &mut Vec<u8>,
        mut of: impl FnMut(usize, &mut Vec<u8>) -> Result<bool>,
    ) -> Result<()> {
        let from = out.len();
        out.extend_from_slice(&self.head);
        if self.slots.is_empty() {
            return Ok(());
        }
        let columns = match self.index.is_empty() {
            true => &[][..],
            false => entry.get(key::PREFIX..).ok_or_else(key::corrupt)?,
        };
        let own = match self.own.is_empty() {
            true => &[][..],
            false => own_columns(entry, value)?,
        };
        for (is_own, parts, all) in [(false, &self.index, columns), (true, &self.own, own)] {
            let mut rest = all;
            for p in parts {
                let (at, next) = exact::next(p.kind, rest)?;
                if let Some(slot) = p.slot {
                    let from = all.len() - rest.len() + 1;
                    self.places[slot] = Place {
                        own: is_own,
                        at: at.map(|len| (from as u32, (from + len) as u32)),
                    };
                }
                rest = next;
            }
        }
        let slots = self.slots.iter().zip(&self.places).zip(&self.beside);
        for (((column, kind), place), beside) in slots {
            let is_there = match (beside, place.at) {
                (Some(n), _) => of(*n, out)?,
                (None, None) => false,
                (None, Some((lo, hi))) => {
                    let all = if place.own { own } else { columns };
                    exact::push(*kind, &all[lo as usize..hi as usize], out)?;
                    true
                }
            };
            if !is_there {
                row::set_null(&mut out[from..], *column);
            }
        }
        Ok(())
    }
}
