use super::super::gather::{Gathered, inputs};
use crate::batch::Column;
use crate::error::SqlState;
use crate::expr::{AggExpr, Expr, Ordered};
use crate::memory::MemoryBudget;
use crate::plan::SortKey;
use crate::scalar::eval::Env;
use crate::types::{Datum, SqlType};

/// A group without a value takes no room, whatever the first row holds, and what the others
/// take is reserved.
#[test]
fn groups_without_a_value_copy_none() {
    let long = "x".repeat(1 << 20);
    let mut rows = vec![Datum::Text(long.as_str().into())];
    rows.resize(2001, Datum::Null);
    rows.push(Datum::Text("y".into()));
    let all = Column::from_datums(SqlType::TEXT, &rows).unwrap();
    let order = vec![SortKey::asc(Expr::Column(0))];
    let half = vec![Expr::lit(Datum::Float8(0.5))];
    let ps = Column::from_datums(SqlType::FLOAT8, &vec![Datum::Float8(0.5); rows.len()]).unwrap();
    for (func, direct, given) in [
        (Ordered::Mode, vec![], vec![]),
        (Ordered::Disc, half, vec![ps]),
    ] {
        let a = AggExpr::ordered(func, direct, order.clone());
        let mut kept = Gathered::new(&a, &inputs(&a), &[SqlType::TEXT]).unwrap();
        let each: Vec<u32> = (0..rows.len() as u32).collect();
        let free = &mut |_| Ok(());
        kept.add(&[Some(&all)], &each, &each, free).unwrap();
        kept.seal(rows.len(), free).unwrap();
        let finish = |bytes: usize| {
            let budget = MemoryBudget::new(bytes);
            kept.finish(
                0,
                rows.len(),
                &given,
                SqlType::TEXT,
                &Env::default(),
                &budget,
            )
        };
        let c = finish(4 << 20).unwrap().unwrap();
        assert!(c.heap_bytes() < 3 << 20, "{}", c.heap_bytes());
        for (i, d) in rows.iter().enumerate() {
            assert_eq!(c.datum(i), *d);
        }
        assert_eq!(finish(1 << 20).unwrap_err().state, SqlState::OutOfMemory);
    }
}
