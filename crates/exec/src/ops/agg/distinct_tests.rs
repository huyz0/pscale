//! The `DISTINCT` set charges, before it grows, every byte it then holds
//! (AC-69), batch after batch of new values in one group and in many.

use super::distinct::Distinct;
use crate::batch::Column;
use crate::types::{Datum, SqlType};

fn grow(ty: SqlType, value: impl Fn(i64) -> Datum, groups: u32) {
    let mut d = Distinct::new(ty).unwrap();
    let mut kept = Vec::new();
    // An empty set holds its first offset, counted with the operator.
    let mut charged = d.bytes();
    let mut next = 0;
    for batch in 0..40 {
        let n = 1 + batch * 37 % 200;
        let datums: Vec<Datum> = (0..n).map(|i| value(next + i as i64)).collect();
        next += n as i64;
        let col = Column::from_datums(ty, &datums).unwrap();
        let rows: Vec<u32> = (0..n as u32).collect();
        let gid: Vec<u32> = (0..n as u32).map(|i| i % groups).collect();
        let before = d.bytes();
        let mut call = 0;
        d.keep_new(u64::MAX, &col, &rows, &gid, &mut kept, &mut |b| {
            call += b;
            Ok(())
        })
        .unwrap();
        assert_eq!(kept.len(), n, "every value is new");
        // Charged before growing: at least what this call added.
        assert!(
            call >= d.bytes() - before,
            "batch {batch}: charged {call}, grew {}",
            d.bytes() - before
        );
        charged += call;
        assert!(
            charged >= d.bytes(),
            "batch {batch}: {charged} < {}",
            d.bytes()
        );
    }
}

#[test]
fn a_distinct_set_charges_what_it_grows_by() {
    grow(SqlType::INT8, Datum::Int8, 1);
    grow(SqlType::INT8, Datum::Int8, 7);
    grow(
        SqlType::TEXT,
        |i| Datum::Text(format!("value {i}").into()),
        3,
    );
}
