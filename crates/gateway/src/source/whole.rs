//! Rows that were stored without the last columns of their table, given what they lack.

use std::sync::Arc;

use pscale_exec::Result;
use pscale_exec::memory::Reservation;
use pscale_exec::ops::RowCursor;
use pscale_exec::plan::{IndexRef, TableRef};
use pscale_exec::row::Short;

use super::{Cursor, Reader};

/// About the most bytes that rows lent together are given: a long default is not copied for a
/// whole batch at once.
const GIVEN: usize = 1 << 20;

impl Reader {
    /// `rows` of `table`, each with all its columns.
    pub(super) fn completed(&self, table: &TableRef, rows: Cursor) -> Cursor {
        match &table.short {
            None => rows,
            Some(short) => Box::new(Whole::new(
                rows,
                Arc::clone(short),
                self.budget.reservation(),
            )),
        }
    }
}

/// Makes `row` whole behind those that are `made`, whose room is charged to `held`.
fn make(short: &Short, row: &[u8], (made, held): (&mut Vec<u8>, &mut Reservation)) -> Result<()> {
    let most = made.len() + row.len() + short.growth();
    if most > made.capacity() {
        let room = most.max(2 * made.capacity());
        held.resize(room)?;
        made.reserve_exact(room - made.len());
    }
    short.complete(row, made)
}

struct Whole {
    rows: Cursor,
    short: Arc<Short>,
    /// The most rows lent together.
    most: usize,
    /// Those completed last, one after another.
    made: Vec<u8>,
    /// Which of the rows lent they are, and where each ends.
    ends: Vec<(usize, usize)>,
    /// For the room that `made` has.
    held: Reservation,
}

impl Whole {
    fn new(rows: Cursor, short: Arc<Short>, held: Reservation) -> Self {
        Whole {
            rows,
            most: 1 + GIVEN / short.growth().max(1),
            short,
            made: Vec::new(),
            ends: Vec::new(),
            held,
        }
    }
}

impl RowCursor for Whole {
    fn next_row(&mut self) -> Result<Option<&[u8]>> {
        let Some(row) = self.rows.next_row()? else {
            return Ok(None);
        };
        if !self.short.is_short(row) {
            return Ok(Some(row));
        }
        self.made.clear();
        make(&self.short, row, (&mut self.made, &mut self.held))?;
        Ok(Some(&self.made))
    }

    fn rest(&mut self) {
        self.rows.rest();
        self.made = Vec::new();
        self.held = self.held.another();
    }

    fn turn(&mut self) -> Result<()> {
        self.rows.turn()
    }

    fn expect(&mut self, rows: usize) {
        self.rows.expect(rows);
    }

    fn is_broad(&mut self) -> Result<bool> {
        self.rows.is_broad()
    }

    fn has_more(&mut self, rows: usize) -> Result<bool> {
        self.rows.has_more(rows)
    }

    fn covers(&mut self, table: &TableRef, index: &IndexRef, wanted: &[bool]) -> bool {
        self.rows.covers(table, index, wanted)
    }

    fn knows(&mut self, table: &TableRef, wanted: &[bool]) -> bool {
        self.rows.knows(table, wanted)
    }

    fn lends(&self) -> bool {
        self.rows.lends()
    }

    fn rows<'a>(&'a mut self, max: usize, rows: &mut Vec<&'a [u8]>) -> Result<()> {
        let from = rows.len();
        self.rows.rows(max.min(self.most), rows)?;
        self.made.clear();
        self.ends.clear();
        for (i, row) in rows.iter().enumerate().skip(from) {
            if self.short.is_short(row) {
                make(&self.short, row, (&mut self.made, &mut self.held))?;
                self.ends.push((i, self.made.len()));
            }
        }
        let mut start = 0;
        for &(i, end) in &self.ends {
            rows[i] = &self.made[start..end];
            start = end;
        }
        Ok(())
    }

    fn split(&mut self) -> Result<Vec<Cursor>> {
        let parts = self.rows.split()?.into_iter();
        let whole =
            |c| Box::new(Whole::new(c, Arc::clone(&self.short), self.held.another())) as Cursor;
        Ok(parts.map(whole).collect())
    }
}

#[cfg(test)]
mod tests {
    use pscale_exec::memory::MemoryBudget;
    use pscale_exec::row::Lacked;

    use super::*;

    /// Gives all its rows at once.
    struct Given(Vec<Vec<u8>>, usize);

    impl RowCursor for Given {
        fn next_row(&mut self) -> Result<Option<&[u8]>> {
            self.1 += 1;
            Ok(self.0.get(self.1 - 1).map(Vec::as_slice))
        }

        fn rows<'a>(&'a mut self, max: usize, rows: &mut Vec<&'a [u8]>) -> Result<()> {
            let all = self.0[self.1..].iter().take(max);
            self.1 += all.len();
            rows.extend(all.map(Vec::as_slice));
            Ok(())
        }
    }

    fn cursor(value: usize) -> Whole {
        let rows = (0..8u8).map(|i| match i % 3 {
            0 => vec![2, 0, 1, 9],
            _ => vec![1, 0, 1],
        });
        let short = Short::new(1, vec![Lacked::Value(vec![9; value].into())]).unwrap();
        Whole::new(
            Box::new(Given(rows.collect(), 0)),
            Arc::new(short),
            MemoryBudget::new(4 * GIVEN).reservation(),
        )
    }

    #[test]
    fn rows_come_whole_one_by_one_and_together() {
        let whole = [2, 0, 1, 9];
        let mut one = cursor(1);
        for _ in 0..8 {
            assert_eq!(one.next_row().unwrap(), Some(&whole[..]));
        }
        assert_eq!(one.next_row().unwrap(), None);
        for max in 1..9 {
            let (mut some, mut seen) = (cursor(1), 0);
            loop {
                let mut rows: Vec<&[u8]> = vec![&[7]];
                some.rows(max, &mut rows).unwrap();
                assert_eq!(rows[0], [7]);
                assert!(rows[1..].iter().all(|r| *r == whole), "{rows:?}");
                if rows.len() == 1 {
                    break;
                }
                seen += rows.len() - 1;
            }
            assert_eq!(seen, 8);
        }
    }

    #[test]
    fn a_long_value_is_copied_for_few_rows_at_once() {
        let mut long = cursor(GIVEN / 2);
        let mut rows = Vec::new();
        long.rows(100, &mut rows).unwrap();
        assert!((1..=3).contains(&rows.len()), "{}", rows.len());
        // Its room is the statement's.
        let mut dear = cursor(5 * GIVEN);
        assert_eq!(dear.next_row().unwrap().map(<[u8]>::len), Some(4));
        assert_eq!(dear.next_row().unwrap_err().state.code(), "53200");
    }
}
