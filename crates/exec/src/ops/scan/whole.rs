//! Where a scan reads the whole table though an index finds its rows: they are so many, or the table is
//! so small.

use super::keys::key_values;
use super::{Access, Rows, Scan};
use crate::error::Result;
use crate::expr::Expr;
use crate::ops::{Context, KeyEnd, OUT_ROWS, RowCursor};
use crate::plan::range_tests;
use crate::types::Datum;

/// Keys that are looked up whatever the table's size: that costs less than to look at it.
const SURE: usize = 8;

/// Rows that are scanned in less time than one is found by its key.
const SCANNED: usize = 8;

/// What a column of the index equals by which a scan finds the rows of the keys it is asked for.
#[derive(Clone, Copy)]
pub(super) enum By {
    /// The part of the key with this place.
    Key(usize),
    /// The value with this place in the range that the scan reads.
    Pinned(usize),
}

impl Scan {
    /// What the index's first columns equal: those of the output that `columns` has, by their places in
    /// it, and those that the range pins. None if the keys have no part in it.
    pub(super) fn parts(&self, columns: &[Option<usize>]) -> Vec<By> {
        let index = self.index.iter().flat_map(|(i, ..)| &i.columns);
        let pins = self.pins();
        let place = |c: &usize| {
            let is = |o: &Option<usize>| o.is_some_and(|o| self.projection.get(o) == Some(c));
            let pin = pins.iter().position(|(p, _)| p == c).map(By::Pinned);
            pin.or_else(|| columns.iter().position(is).map(By::Key))
        };
        let parts: Vec<By> = index.map_while(place).collect();
        match parts.iter().any(|p| matches!(p, By::Key(_))) {
            true => parts,
            false => Vec::new(),
        }
    }

    /// The rows with the keys asked for, if it is asked for some. None if the scan has so few rows that
    /// it reads them all.
    pub(super) fn asked(&mut self, cx: &Context<'_>) -> Result<Option<Rows>> {
        self.by_key = false;
        let (Some((index, _, only)), Some((asked, parts))) = (self.index.clone(), &self.keys)
        else {
            return Ok(None);
        };
        let pins = self.pins().into_iter().map(|(_, v)| v.clone());
        let pins = key_values(&pins.collect::<Vec<_>>(), &cx.env)?;
        let (Some(pins), false) = (pins, asked.rows.is_empty()) else {
            self.by_key = true;
            return Ok(Some(Rows::None));
        };
        if asked.rows.len() > SURE && self.has_few(asked.rows.len(), &pins, cx)? {
            return Ok(None);
        }
        let key = |k: &Vec<Datum>| {
            let value = |p: &By| match *p {
                By::Key(p) => k[p].clone(),
                By::Pinned(p) => pins[p].clone(),
            };
            parts.iter().map(value).collect()
        };
        let keys: Vec<Vec<Datum>> = asked.rows.iter().map(key).collect();
        // Before the index is asked whether it has all that is read.
        self.test_all();
        let mut found = cx.source.probe(&self.table, &index, &keys)?;
        let covered = found.covers(&self.table, &index, &self.wanted);
        // Who asked for the keys tests them, whatever rows there are.
        let (rows, broad) = match only {
            true => (self.begun(found, false)?, false),
            false => self.unless_broad(found, covered, cx)?,
        };
        self.by_key = !broad;
        Ok(Some(rows))
    }

    /// The columns that the range has values for, each with its value.
    fn pins(&self) -> Vec<(usize, &Expr)> {
        match (&self.access, &self.index) {
            (Access::Range { index, lo, .. }, Some((_, n, _))) => {
                let values = lo.iter().flat_map(|b| &b.values);
                index.columns.iter().copied().zip(values).take(*n).collect()
            }
            _ => Vec::new(),
        }
    }

    /// Whether to read all the rows of the scan costs no more than to find those of `keys` keys.
    fn has_few(&self, keys: usize, pins: &[Datum], cx: &Context<'_>) -> Result<bool> {
        let mut all = match &self.access {
            Access::Range { index, .. } => {
                let end = Some(KeyEnd {
                    values: pins,
                    inclusive: true,
                });
                cx.source.range(&self.table, index, end, end)?
            }
            _ => cx.source.scan(&self.table)?,
        };
        // Each of them is looked up too.
        if all.has_more(keys)? {
            return Ok(false);
        }
        let few = SCANNED * keys;
        all.expect(few);
        for _ in 0..few {
            if all.next_row()?.is_none() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The rows of `cursor`, which gave none yet, or those of the whole table if that is less work and
    /// more than a few are wanted; which of the two. It is never less work if the index has all that is
    /// read of the rows: they are not looked up then.
    pub(super) fn unless_broad(
        &self,
        mut cursor: Box<dyn RowCursor + Send>,
        covered: bool,
        cx: &Context<'_>,
    ) -> Result<(Rows, bool)> {
        let broad = !covered && self.most == OUT_ROWS && cursor.is_broad()?;
        if broad {
            cursor = cx.source.scan(&self.table)?;
        }
        Ok((self.begun(cursor, false)?, broad))
    }

    /// The rows that an index finds. If their order is `free` they may be read from the whole table: then
    /// the filter tests what the index stood for too, and that first, as it kept the rest from
    /// failing on other rows.
    pub(super) fn found(
        &mut self,
        mut cursor: Box<dyn RowCursor + Send>,
        backward: bool,
        free: bool,
        cx: &Context<'_>,
    ) -> Result<Rows> {
        let covered = match &self.access {
            Access::Range { index, .. } | Access::Probe { index, .. } => {
                if !free {
                    cursor.keep_order(&self.table, index)?;
                }
                cursor.covers(&self.table, index, &self.wanted)
            }
            Access::All | Access::Key(_) => false,
        };
        if !free {
            return self.begun(cursor, backward);
        }
        let (rows, broad) = self.unless_broad(cursor, covered, cx)?;
        if broad {
            self.test_all();
        }
        Ok(rows)
    }

    /// Has the filter test what the access stands for too.
    fn test_all(&mut self) {
        let mut tests = self.access.tests(&self.table);
        if tests.is_empty() || std::mem::replace(&mut self.all_tested, true) {
            return;
        }
        // Its rows cost less from now on, and an index may stand for more of the filter.
        self.passed.anew();
        match self.filter.take() {
            Some(Expr::And(v)) => tests.extend(v),
            e => tests.extend(e),
        }
        self.filter = Some(Expr::And(tests));
        self.reads_of_filter();
    }

    /// Notes the columns that the filter reads.
    pub(super) fn reads_of_filter(&mut self) {
        if let Some(f) = &self.filter {
            f.visit(&mut |x| {
                if let Expr::Column(i) = x {
                    self.wanted[*i] = true;
                    self.tested[*i] = true;
                }
            });
        }
    }
}

impl Access {
    /// What it tests of the rows of `table`.
    pub(super) fn tests(&self, table: &crate::plan::TableRef) -> Vec<Expr> {
        match self {
            Access::Range {
                index,
                lo,
                hi,
                not_null,
                ..
            } => range_tests((table, index), (lo.as_ref(), hi.as_ref()), *not_null),
            Access::Probe { index, key, .. } => {
                let parts = index.columns.iter().zip(key);
                parts.map(|(c, part)| part.test(table, *c)).collect()
            }
            Access::All | Access::Key(_) => Vec::new(),
        }
    }
}
