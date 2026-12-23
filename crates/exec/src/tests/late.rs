//! Rows walked for a filter first and for the other columns once it kept them ([`Late`]) are
//! those that a [`Block`] of every column gives.

use std::cell::Cell;

use super::row::Encoded;
use crate::batch::Column;
use crate::ops::RowCursor;
use crate::row::{Block, Gathered, Late, encode};
use crate::testgen::{Rng, value};
use crate::types::{Datum, Field, SqlType, TypeKind};

fn columns(schema: &[Field]) -> Vec<Column> {
    let one = |f: &Field| Column::with_capacity(f.ty, 4).unwrap();
    schema.iter().map(one).collect()
}

/// Rows that lie in memory, lent up to `.1` at once, but for every third batch.
struct Lending(Vec<Vec<u8>>, usize, usize, Cell<usize>);

impl RowCursor for Lending {
    fn next_row(&mut self) -> crate::error::Result<Option<&[u8]>> {
        self.2 += 1;
        Ok(self.0.get(self.2 - 1).map(Vec::as_slice))
    }

    fn lends(&self) -> bool {
        self.3.set(self.3.get() + 1);
        !self.3.get().is_multiple_of(3)
    }

    fn rows<'a>(&'a mut self, max: usize, rows: &mut Vec<&'a [u8]>) -> crate::error::Result<()> {
        let from = self.2;
        self.2 = self.0.len().min(from + self.1.min(max));
        rows.extend(self.0[from..self.2].iter().map(Vec::as_slice));
        Ok(())
    }
}

const KINDS: [TypeKind; 6] = [
    TypeKind::Int4,
    TypeKind::Bool,
    TypeKind::Text,
    TypeKind::Int8,
    TypeKind::Numeric,
    TypeKind::Bytea,
];

#[test]
fn the_rows_a_filter_keeps_are_whole() {
    for seed in 0..200 {
        let mut rng = Rng::new(seed);
        let width = 1 + rng.below(40) as usize;
        let schema: Vec<Field> = (0..width)
            .map(|_| Field::new("c", SqlType::of(KINDS[rng.below(6) as usize]), true))
            .collect();
        let wanted: Vec<bool> = (0..width).map(|_| !rng.chance(4)).collect();
        // A filter over some of the first columns, or none.
        let reach = rng.below(1 + width as u64 / 2) as usize;
        let tested: Vec<bool> = (0..width)
            .map(|c| c < reach && wanted[c] && rng.chance(2))
            .collect();
        let rows: Vec<Vec<u8>> = (0..1 + rng.below(400))
            .map(|_| {
                let row: Vec<Datum> = schema
                    .iter()
                    .map(|f| match rng.chance(4) {
                        true => Datum::Null,
                        false => value(&mut rng, f.ty.kind),
                    })
                    .collect();
                let mut b = Vec::new();
                encode(&row, &schema, &mut b).unwrap();
                b
            })
            .collect();
        let total = rows.len();
        let lie: Vec<&[u8]> = rows.iter().map(Vec::as_slice).collect();
        let mut cursor: Box<dyn RowCursor> = match rng.chance(2) {
            true => Box::new(Encoded(rows.clone(), 0)),
            false => Box::new(Lending(
                rows.clone(),
                1 + rng.below(99) as usize,
                0,
                Cell::new(0),
            )),
        };
        let mut gathered = Gathered::default();
        let mut block = Block::new(&schema, &wanted);
        let mut late = Late::new(&schema, &wanted, &tested, &[]);
        let (mut want, mut got) = (columns(&schema), columns(&schema));
        let mut done = 0;
        while done < total {
            let max = 1 + rng.below(150) as usize;
            let mut rows = Vec::new();
            gathered.fill(&mut *cursor, max, &mut rows).unwrap();
            let n = rows.len();
            assert!(0 < n && n <= max, "seed {seed}");
            let lie = &lie[done..done + n];
            assert_eq!(rows, lie, "seed {seed}");
            block.walk(lie, |_| true).unwrap();
            late.first(&rows, &mut got, |c| tested[c]).unwrap();
            // Few of them, most of them, all or none.
            let share = rng.below(5);
            let kept: Vec<u32> = (0..n as u32).filter(|_| rng.below(4) < share).collect();
            let few = rng.chance(2);
            late.rest(&rows, &mut got, (&kept, few), |c| !tested[c])
                .unwrap();
            block.read(lie, &mut want, None, |_| true).unwrap();
            for c in (0..width).filter(|&c| wanted[c]) {
                let all: Vec<u32> = (0..n as u32).collect();
                let picks = if few && !tested[c] { &kept } else { &all };
                assert_eq!(got[c].len(), picks.len(), "seed {seed} column {c}");
                for (i, &r) in picks.iter().enumerate() {
                    let (a, b) = (got[c].datum(i), want[c].datum(r as usize));
                    assert_eq!(format!("{a:?}"), format!("{b:?}"), "seed {seed} column {c}");
                }
            }
            done += n;
        }
    }
}

/// Rows put aside are cut at 256 KiB as those of a block are, and one larger is taken.
#[test]
fn large_rows_put_aside_are_cut() {
    let mut schema = vec![Field::new("id", SqlType::INT8, true)];
    schema.extend((0..4).map(|_| Field::new("t", SqlType::TEXT, true)));
    let row = |len: usize| {
        let mut row = vec![Datum::Int8(len as i64)];
        row.extend((0..4).map(|_| Datum::Text("x".repeat(len).into())));
        let mut b = Vec::new();
        encode(&row, &schema, &mut b).unwrap();
        b
    };
    let mut cursor = Encoded(vec![row(50_000), row(3 << 20), row(1), row(2)], 0);
    let tested = [true, false, false, false, false];
    let mut late = Late::new(&schema, &[true; 5], &tested, &[]);
    let mut gathered = Gathered::default();
    let mut cols = columns(&schema);
    for len in [3 << 20, 2] {
        let mut rows = Vec::new();
        gathered.fill(&mut cursor, 1024, &mut rows).unwrap();
        assert_eq!(rows.len(), 2);
        late.first(&rows, &mut cols, |c| tested[c]).unwrap();
        late.rest(&rows, &mut cols, (&[1], true), |c| !tested[c])
            .unwrap();
        assert_eq!(cols[4].values.bytes(0).len(), len);
    }
}

/// The halves of a character in two rows are not text, though together they are.
#[test]
fn a_character_cut_between_rows_is_refused() {
    let schema = [Field::new("t", SqlType::TEXT, true)];
    let row = |bytes: &[u8]| {
        let mut b = Vec::new();
        encode(
            &[Datum::Text("?".repeat(bytes.len()).into())],
            &schema,
            &mut b,
        )
        .unwrap();
        let at = b.len() - bytes.len();
        b[at..].copy_from_slice(bytes);
        b
    };
    let read = |rows: Vec<Vec<u8>>| {
        let rows: Vec<&[u8]> = rows.iter().map(Vec::as_slice).collect();
        let mut block = Block::new(&schema, &[true]);
        block.walk(&rows, |_| true).unwrap();
        block.read(&rows, &mut columns(&schema), None, |_| true)
    };
    let e = "\u{e9}".as_bytes();
    assert!(read(vec![row(e), row(b"e"), row(e)]).is_ok());
    let state = read(vec![row(&e[..1]), row(&e[1..])]).unwrap_err().state;
    assert_eq!(state, crate::error::SqlState::DataCorrupted);
}
