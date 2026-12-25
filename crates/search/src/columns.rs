//! Other columns that an index has beside its words or vectors, and conditions over them that a search takes.

mod read;

use lucene_codecs::field_infos::{DocValuesSkipIndexType, DocValuesType, FieldInfo, IndexOptions};
use lucene_index::index_writer::{InvertedField, InvertedTerms};
use lucene_mvcc::Document;
use lucene_search::query::{BooleanQuery, Clause, PointsRangeQuery, TermInSetQuery, TermQuery};

pub use read::{Column, Rows};
pub(crate) use read::{count, read};

/// The field that says of which columns a row has a value, has none, or has one that is not here. Its terms are one of
/// the three below and the column's number. The columns' own fields come after it.
const STATE: &str = "state";
const VALUE: u8 = 0;
const NULL: u8 = 1;
const LONG: u8 = 2;

/// Longer values than this many bytes are not kept.
pub const MOST_BYTES: usize = 1 << 10;
/// The most columns.
pub const MOST_COLUMNS: usize = 32;

/// What a search can ask of a column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Numbers, by their order.
    Ordered,
    /// Bytes, by whether they are equal.
    Equal,
    /// Bytes, nothing: they are there to be read.
    Kept,
}

/// What a row has in a column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Value<'a> {
    /// SQL's null.
    Null,
    /// In a column of [`Kind::Ordered`].
    Number(i64),
    /// In one of the others.
    Bytes(&'a [u8]),
}

/// The kinds of the columns that an index has beside, and what a row has in them.
pub type Beside<'a> = (&'a [Kind], &'a [Value<'a>]);

/// Nothing beside.
pub const NONE: Beside<'static> = (&[], &[]);

/// What a row must have in one column.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Condition {
    /// Which of the index's columns, from 0.
    pub column: usize,
    /// What its value must be.
    pub test: Test,
}

/// What a value is asked. Of null only the third holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Test {
    /// A number in one of these ranges, both ends included, of a column of [`Kind::Ordered`].
    Within(Vec<(i64, i64)>),
    /// One of these, in a column of [`Kind::Equal`].
    Among(Vec<Vec<u8>>),
    /// No value.
    IsNull,
    /// Any value.
    NotNull,
}

impl Condition {
    /// The bytes that it holds.
    pub fn size(&self) -> usize {
        let test = match &self.test {
            Test::Within(ranges) => ranges.capacity() * size_of::<(i64, i64)>(),
            Test::Among(all) => {
                let bytes = all.iter().map(Vec::capacity).sum::<usize>();
                bytes + all.capacity() * size_of::<Vec<u8>>()
            }
            Test::IsNull | Test::NotNull => 0,
        };
        size_of::<Self>() + test
    }

    /// Whether it may hold for a row that has `values` beside: it does or nobody can tell.
    pub fn may_hold(&self, values: &[Value<'_>]) -> bool {
        match (&self.test, values.get(self.column)) {
            (Test::IsNull, Some(v)) => *v == Value::Null,
            (_, Some(Value::Null)) => false,
            (Test::Within(ranges), Some(Value::Number(n))) => {
                ranges.iter().any(|(from, to)| (from..=to).contains(&n))
            }
            (Test::Among(all), Some(Value::Bytes(b))) => {
                b.len() > MOST_BYTES || all.iter().any(|v| v == b)
            }
            // There is one, or nobody knows.
            _ => true,
        }
    }
}

/// The name of the field of the column with this number.
fn field(column: usize) -> String {
    format!("column{column}")
}

/// The fields of these columns, the first with the number `first`: none without a column.
pub(crate) fn fields(kinds: &[Kind], first: i32) -> Vec<FieldInfo> {
    if kinds.is_empty() {
        return Vec::new();
    }
    let docs = |f: FieldInfo| {
        f.with_index_options(IndexOptions::Docs)
            .with_omit_norms(true)
    };
    let kept = |f: FieldInfo, of| f.with_doc_values(of, DocValuesSkipIndexType::None, -1);
    let one = |(at, kind): (usize, &Kind)| {
        let f = FieldInfo::new(field(at), first + 1 + at as i32);
        match kind {
            Kind::Ordered => kept(f, DocValuesType::Numeric).with_points(1, 1, 8),
            Kind::Equal => kept(docs(f), DocValuesType::Sorted),
            Kind::Kept => kept(f, DocValuesType::Binary),
        }
    };
    let state = docs(FieldInfo::new(STATE, first));
    [state]
        .into_iter()
        .chain(kinds.iter().enumerate().map(one))
        .collect()
}

/// `doc` with the values of the columns of these kinds.
pub(crate) fn add(mut doc: Document, first: i32, kinds: &[Kind], values: &[Value<'_>]) -> Document {
    debug_assert_eq!(kinds.len(), values.len());
    if kinds.is_empty() {
        return doc;
    }
    let mut states = Vec::with_capacity(kinds.len());
    for (at, (kind, value)) in kinds.iter().zip(values).enumerate() {
        let number = first + 1 + at as i32;
        let state = match *value {
            Value::Null => NULL,
            Value::Number(n) => {
                debug_assert_eq!(*kind, Kind::Ordered);
                doc = doc.with_long(number, n).with_number(number, n);
                VALUE
            }
            Value::Bytes(b) if b.len() > MOST_BYTES => LONG,
            Value::Bytes(b) => {
                if *kind == Kind::Equal {
                    doc = doc.with_keyword(number, b);
                }
                doc = doc.with_bytes(number, b);
                VALUE
            }
        };
        states.push([state, at as u8]);
    }
    // The dictionary's order.
    states.sort_unstable();
    let mut terms = InvertedTerms::with_capacity(states.len(), 2 * states.len(), 0);
    for state in &states {
        terms.push::<&[u8]>(state, 1, &[], &[], &[]);
    }
    doc.inverted.push(InvertedField {
        field_number: first,
        terms,
        norm: None,
    });
    doc
}

/// What finds the rows that `all` hold for, and those of which nobody can tell without the row.
pub(crate) fn filter(all: &[Condition]) -> Vec<Clause> {
    let one = |c: &Condition| match &c.test {
        Test::Among(_) => either(vec![known(c), state(LONG, c.column)]),
        _ => known(c),
    };
    all.iter().map(one).collect()
}

/// What finds the rows of which nobody can tell whether `all` hold, and maybe others: none if there can be no such row.
pub(crate) fn unsure(all: &[Condition]) -> Option<Clause> {
    let texts = all.iter().filter(|c| matches!(c.test, Test::Among(_)));
    let texts: Vec<_> = texts.map(|c| c.column).collect();
    (!texts.is_empty()).then(|| long(&texts))
}

/// What finds the rows with a value in one of these columns that is not here.
fn long(columns: &[usize]) -> Clause {
    either(columns.iter().map(|&c| state(LONG, c)).collect())
}

/// What finds the rows that `c` is known to hold for.
fn known(c: &Condition) -> Clause {
    match &c.test {
        Test::Within(ranges) => {
            let one = |&(from, to): &(i64, i64)| PointsRangeQuery::new(field(c.column), from, to);
            either(ranges.iter().map(|r| one(r).into()).collect())
        }
        Test::Among(values) => TermInSetQuery::new(field(c.column), values.iter().cloned()).into(),
        Test::IsNull => state(NULL, c.column),
        Test::NotNull => either(vec![state(VALUE, c.column), state(LONG, c.column)]),
    }
}

fn state(of: u8, column: usize) -> Clause {
    TermQuery::new(STATE, [of, column as u8]).into()
}

fn either(mut any: Vec<Clause>) -> Clause {
    if any.len() == 1 {
        return any.remove(0);
    }
    let any = BooleanQuery {
        should: any,
        ..BooleanQuery::default()
    };
    any.into()
}
