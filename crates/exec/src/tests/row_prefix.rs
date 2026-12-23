//! Rows of which only the leading columns of a fixed width are read have a loop of their own.

use super::row::columns;
use crate::row::{Block, encode};
use crate::types::{Datum, Field, SqlType};

/// What a block reads of `row` in its first two columns, or how it fails: as the first row it ever
/// sees, and once it has seen enough to know where they are in each.
fn both(schema: &[Field], good: &[u8], row: &[u8]) -> [Result<String, String>; 2] {
    let wanted: Vec<bool> = (0..schema.len()).map(|c| c < 2).collect();
    [false, true].map(|later| {
        let mut block = Block::new(schema, &wanted);
        let mut cols = columns(schema);
        if later {
            block.walk(&vec![good; 65], |_| true).unwrap();
        }
        // A null before it, so that places left from another row would show.
        let rows = [good, row, good];
        let read = block
            .walk(&rows, |_| true)
            .and_then(|()| block.read(&rows, &mut cols, None, |_| true));
        read.map(|()| format!("{:?} {:?}", cols[0], cols[1]))
            .map_err(|e| format!("{e:?}"))
    })
}

#[test]
fn a_known_prefix_reads_and_refuses_as_a_walk_does() {
    let field = |i: usize, ty| Field::new(format!("c{i}"), ty, true);
    // Read to their end; with a column behind those read; with more than eight.
    for (fixed, text) in [(2, false), (3, true), (12, true)] {
        let mut schema: Vec<Field> = (0..fixed).map(|i| field(i, SqlType::INT4)).collect();
        schema.extend(text.then(|| field(fixed, SqlType::TEXT)));
        let encoded = |nulls: usize| {
            let row: Vec<Datum> = (0..schema.len())
                .map(|i| match nulls >> i & 1 {
                    1 => Datum::Null,
                    _ if i == fixed => Datum::Text("abc".into()),
                    _ => Datum::Int4(i as i32 * 1000 - 3),
                })
                .collect();
            let mut out = Vec::new();
            encode(&row, &schema, &mut out).unwrap();
            out
        };
        for nulls in 0..8 {
            let (good, row) = (encoded(1), encoded(nulls));
            let [first, later] = both(&schema, &good, &row);
            assert!(first.is_ok(), "{first:?}");
            assert_eq!(first, later, "nulls {nulls:b}");
            let mut damaged: Vec<Vec<u8>> = (0..row.len()).map(|n| row[..n].to_vec()).collect();
            damaged.push([&row[..], &[0]].concat());
            damaged.push([&[row[0] + 1], &row[1..]].concat());
            damaged.push([&row[..1], &[1], &row[2..]].concat());
            let mut refused = 0;
            for bad in &damaged {
                let [first, later] = both(&schema, &good, bad);
                assert_eq!(first, later, "{} of {} bytes", bad.len(), row.len());
                refused += usize::from(first.is_err());
            }
            // Behind the columns read, a cut or longer row is as good as a whole one.
            assert!(refused >= 5, "{refused}");
            assert_eq!(refused == damaged.len(), fixed == 2, "{refused}");
        }
    }
}
