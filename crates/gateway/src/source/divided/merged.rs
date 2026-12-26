//! The rows of several partitions in the order of an index.

use super::*;

/// The next rows of one of the pieces, and their keys in the index that gives the order.
#[derive(Default)]
struct Next {
    rows: Vec<u8>,
    keys: Vec<u8>,
    /// Where each of them ends, of the rows and of the keys.
    ends: Vec<(usize, usize)>,
    at: usize,
    /// How many are to be taken next.
    take: usize,
}

impl Next {
    fn range(&self, at: usize) -> (Range<usize>, Range<usize>) {
        let (row, key) = match at {
            0 => (0, 0),
            at => self.ends[at - 1],
        };
        let end = self.ends[at];
        (row..end.0, key..end.1)
    }

    fn key(&self) -> &[u8] {
        &self.keys[self.range(self.at).1]
    }

    fn row(&self) -> &[u8] {
        &self.rows[self.range(self.at).0]
    }
}

/// Merges pieces that are each in the order of an index.
pub(super) struct Merged {
    pub(super) columns: Vec<usize>,
    pub(super) backward: bool,
    decoder: Decoder,
    /// The index's columns of the rows taken last, the others empty.
    values: Vec<Column>,
    /// The next rows of each piece.
    next: Vec<Next>,
    /// The pieces that have some, as a heap by the key of the next one.
    heap: Vec<usize>,
    /// Whether the first row of the heap's first piece was given.
    given: bool,
    begun: bool,
    held: Reservation,
}

impl Merged {
    pub(super) fn new(table: &TableRef, columns: Vec<usize>, held: Reservation) -> Result<Merged> {
        let wanted: Vec<bool> = (0..table.columns.len())
            .map(|c| columns.contains(&c))
            .collect();
        let values = table.columns.iter();
        let values = values.map(|f| Column::with_capacity(f.ty, 0));
        Ok(Merged {
            columns,
            backward: false,
            decoder: Decoder::new(&table.columns, &wanted)?,
            values: values.collect::<Result<_>>()?,
            next: Vec::new(),
            heap: Vec::new(),
            given: false,
            begun: false,
            held,
        })
    }

    /// Whether the next row of piece `a` comes before that of `b`.
    fn is_before(&self, a: usize, b: usize) -> bool {
        let by_key = self.next[a].key().cmp(self.next[b].key());
        let by_key = if self.backward {
            by_key.reverse()
        } else {
            by_key
        };
        by_key.then(a.cmp(&b)) == Ordering::Less
    }

    fn sink(&mut self, mut at: usize) {
        loop {
            let mut least = at;
            for child in [2 * at + 1, 2 * at + 2] {
                if child < self.heap.len() && self.is_before(self.heap[child], self.heap[least]) {
                    least = child;
                }
            }
            if least == at {
                return;
            }
            self.heap.swap(at, least);
            at = least;
        }
    }

    /// Takes the next rows of piece `n`; whether there are any.
    fn take(&mut self, n: usize, rows: &mut Cursor) -> Result<bool> {
        let next = &mut self.next[n];
        let had = next.rows.capacity() + next.keys.capacity();
        next.rows.clear();
        next.keys.clear();
        next.ends.clear();
        next.at = 0;
        next.take = (2 * next.take).clamp(FIRST, MOST);
        self.values.iter_mut().for_each(|c| c.keep(&[]));
        self.decoder.restart();
        while next.ends.len() < next.take && next.rows.len() < BYTES {
            let Some(row) = rows.next_row()? else {
                break;
            };
            next.rows.extend_from_slice(row);
            next.ends.push((next.rows.len(), 0));
            self.decoder.row(row, &mut self.values)?;
        }
        self.decoder.finish(&mut self.values);
        for (i, end) in next.ends.iter_mut().enumerate() {
            for c in &self.columns {
                key::push(&mut next.keys, &self.values[*c].datum(i))?;
            }
            end.1 = next.keys.len();
        }
        let has = next.rows.capacity() + next.keys.capacity();
        if has > had {
            self.held.grow(has - had)?;
        }
        Ok(!next.ends.is_empty())
    }

    pub(super) fn next(&mut self, pieces: &mut [Piece]) -> Result<Option<&[u8]>> {
        if !self.begun {
            self.begun = true;
            self.next.resize_with(pieces.len(), Next::default);
            for (n, p) in pieces.iter_mut().enumerate() {
                if self.take(n, &mut p.rows)? {
                    self.heap.push(n);
                }
            }
            for at in (0..self.heap.len() / 2).rev() {
                self.sink(at);
            }
        }
        if let (true, Some(&n)) = (self.given, self.heap.first()) {
            self.next[n].at += 1;
            let is_out = self.next[n].at == self.next[n].ends.len();
            if is_out && !self.take(n, &mut pieces[n].rows)? {
                self.heap.swap_remove(0);
            }
            self.sink(0);
        }
        self.given = true;
        Ok(self.heap.first().map(|n| self.next[*n].row()))
    }
}
