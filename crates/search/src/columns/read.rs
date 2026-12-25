//! The values of the rows that a search finds, by column.

use lucene_mvcc::Snapshot;
use lucene_search::query::{BooleanQuery, Clause};
use lucene_search::reader::{BinaryDocValues, LeafReader, NumericDocValues, SortedDocValues};

use super::{Kind, Value, field, long};
use crate::index::Result;
use crate::words::Making;

/// How many rows are read at once: few first, as nobody knows how long their values are.
const PIECE: usize = 1024;
const FIRST: usize = 32;

/// Which of a segment's values a row has that has none.
const NO_VALUE: i32 = -1;

/// The values of a column, one for each row that was found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Column {
    /// Whether the row has a value.
    pub valid: Vec<bool>,
    /// Of a column of [`Kind::Ordered`]: the value, or 0.
    pub numbers: Vec<i64>,
    /// Of the others: the values one after the other, and where each ends.
    pub bytes: Vec<u8>,
    /// See [`Self::bytes`].
    pub ends: Vec<usize>,
}

impl Column {
    /// The bytes it takes.
    fn size(&self) -> usize {
        self.valid.capacity()
            + 8 * self.numbers.capacity()
            + self.bytes.capacity()
            + 8 * self.ends.capacity()
    }

    /// Value `at` of a column with bytes, if it has one.
    pub fn bytes_at(&self, at: usize) -> Option<&[u8]> {
        let from = at.checked_sub(1).map_or(0, |before| self.ends[before]);
        self.valid[at].then(|| &self.bytes[from..self.ends[at]])
    }

    /// Adds what one more row has.
    pub fn add(&mut self, value: Value<'_>) {
        match value {
            Value::Number(n) => self.add_number(Some(n)),
            Value::Bytes(b) => self.add_bytes(Some(b)),
            // Whoever reads the column reads one of the two.
            Value::Null => {
                self.numbers.push(0);
                self.add_bytes(None);
            }
        }
    }

    fn add_number(&mut self, value: Option<i64>) {
        self.valid.push(value.is_some());
        self.numbers.push(value.unwrap_or(0));
    }

    fn add_bytes(&mut self, value: Option<&[u8]>) {
        self.valid.push(value.is_some());
        self.bytes.extend_from_slice(value.unwrap_or_default());
        self.ends.push(self.bytes.len());
    }
}

/// The rows that a search found, each at the same place in every column.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Rows {
    /// How many.
    pub len: usize,
    /// Their keys, if these are wanted.
    pub keys: Column,
    /// The columns, in the order they were asked for.
    pub columns: Vec<Column>,
}

impl Rows {
    /// The bytes they take.
    pub fn size(&self) -> usize {
        let columns = self.columns.iter().chain([&self.keys]);
        columns.map(Column::size).sum()
    }
}

/// Reads the values of one column in a segment. None if no row there has one.
enum Values<'a> {
    Numbers(Option<Box<dyn NumericDocValues + 'a>>),
    Few(Option<Box<dyn SortedDocValues + 'a>>),
    Bytes(Option<Box<dyn BinaryDocValues + 'a>>),
}

impl Values<'_> {
    /// Adds the values of `docs`, which rise.
    fn read(&mut self, docs: &[i32], to: &mut Column) -> lucene_search::Result<()> {
        match self {
            Values::Numbers(values) => {
                for &doc in docs {
                    let mut value = None;
                    if let Some(v) = values
                        && v.advance_exact(doc)?
                    {
                        value = Some(v.long_value());
                    }
                    to.add_number(value);
                }
            }
            Values::Few(None) | Values::Bytes(None) => docs.iter().for_each(|_| to.add_bytes(None)),
            Values::Few(Some(v)) => {
                let mut ords = Vec::with_capacity(docs.len());
                for &doc in docs {
                    ords.push(if v.advance_exact(doc)? {
                        v.ord_value()
                    } else {
                        NO_VALUE
                    });
                }
                // Each different value is looked up once.
                let mut different = ords.clone();
                different.sort_unstable();
                different.dedup();
                let mut texts = Vec::with_capacity(different.len());
                for &ord in &different {
                    texts.push(match ord {
                        NO_VALUE => None,
                        ord => Some(v.lookup_ord(ord)?),
                    });
                }
                for ord in ords {
                    let at = different.partition_point(|&d| d < ord);
                    to.add_bytes(texts[at].as_deref());
                }
            }
            Values::Bytes(Some(v)) => {
                for &doc in docs {
                    let has = v.advance_exact(doc)?;
                    to.add_bytes(has.then(|| v.binary_value()));
                }
            }
        }
        Ok(())
    }
}

/// How many rows `query` finds in `seen`: bits are counted, and nothing is asked of each row.
pub(crate) fn count(seen: &Snapshot, query: BooleanQuery) -> lucene_mvcc::Result<usize> {
    let mut all = 0;
    for part in seen.columns(&[], Some(&Clause::from(query)))? {
        let whole = || usize::try_from(part.reader().max_doc).unwrap_or(0);
        all += part.live().map_or_else(whole, |l| l.cardinality());
    }
    Ok(all)
}

/// The rows that `query` finds in `seen`, as `making` wants them. None if one of them has a value that is not here. After each thousand rows it asks `hold` for the bytes that it has in all and
/// may take for the next, and ends with its error.
pub(crate) fn read(
    seen: &Snapshot,
    query: BooleanQuery,
    making: Making<'_>,
    mut hold: impl FnMut(usize) -> Result<()>,
) -> lucene_mvcc::Result<Result<Option<Rows>>> {
    let Making {
        kinds,
        columns: wanted,
        keys,
    } = making;
    let mut found = Rows {
        columns: vec![Column::default(); wanted.len()],
        ..Rows::default()
    };
    if wanted.is_empty() && !keys {
        found.len = count(seen, query)?;
        return Ok(Ok(Some(found)));
    }
    if !wanted.is_empty() {
        let mut not_here = query.clone();
        not_here.filter.push(long(wanted));
        if count(seen, not_here)? > 0 {
            return Ok(Ok(None));
        }
    }
    let names: Vec<String> = wanted.iter().map(|&c| field(c)).collect();
    let names: Vec<&str> = names.iter().map(|n| &**n).collect();
    let mut docs: Vec<i32> = Vec::with_capacity(PIECE);
    let mut piece = FIRST;
    for part in seen.columns(&names, Some(&Clause::from(query)))? {
        let reader = part.reader();
        let mut columns = Vec::with_capacity(wanted.len());
        for (&column, name) in wanted.iter().zip(&names) {
            columns.push(match kinds[column] {
                Kind::Ordered => Values::Numbers(reader.numeric_doc_values(name)?),
                Kind::Equal => Values::Few(reader.sorted_doc_values(name)?),
                Kind::Kept => Values::Bytes(reader.binary_doc_values(name)?),
            });
        }
        let live = part.live();
        let end = usize::try_from(reader.max_doc).unwrap_or(0);
        let mut next = 0;
        loop {
            docs.clear();
            while docs.len() < piece && next < end {
                let Some(doc) = live.map_or(Some(next), |l| l.next_set_bit(next)) else {
                    break;
                };
                docs.push(doc as i32);
                next = doc + 1;
            }
            if docs.is_empty() {
                break;
            }
            found.len += docs.len();
            if keys {
                for &doc in &docs {
                    let key = seen.key(part.doc_base() + doc)?;
                    found.keys.add_bytes(Some(&key));
                }
            }
            for (values, column) in columns.iter_mut().zip(&mut found.columns) {
                values.read(&docs, column)?;
            }
            // Each doubles as it grows, and for a moment there are both.
            let size: usize = found.size();
            if let Err(e) = hold(3 * size) {
                return Ok(Err(e));
            }
            piece = PIECE.min(2 * piece);
        }
    }
    Ok(Ok(Some(found)))
}
