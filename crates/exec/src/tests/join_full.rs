//! Full joins against a model that compares every pair, with sides around the size of a batch,
//! null keys, hashes that collide, and what is above it stopping early or starting it over.

use std::sync::Arc;

use super::ops::table;
use crate::expr::{BinaryOp, Expr};
use crate::memory::MemoryBudget;
use crate::ops::{BoxedOp, Context, Join, OUT_ROWS, Operator, collect};
use crate::plan::{JoinKind, PhysicalPlan, TableRef};
use crate::scalar::eval::Env;
use crate::testgen::Rng;
use crate::testgen::source::MemSource;
use crate::types::{Datum, Field, Schema, SqlType};

type Row = Vec<Datum>;

/// A key, null in one row of ten, and the row's number.
fn side(rng: &mut Rng, n: usize, keys: u64) -> Vec<Row> {
    let key = |rng: &mut Rng| match rng.chance(10) {
        true => Datum::Null,
        false => Datum::Int8(rng.below(keys) as i64),
    };
    (0..n)
        .map(|i| vec![key(rng), Datum::Int8(i as i64)])
        .collect()
}

struct Sides {
    src: MemSource,
    tables: [TableRef; 2],
    rows: [Vec<Row>; 2],
}

fn sides(rows: [Vec<Row>; 2]) -> Sides {
    let col = |name: &str| Field::new(name, SqlType::INT8, true);
    let tables = [1, 2].map(|id| {
        let mut t = table(vec![col("k"), col("n")]);
        t.id = id;
        t
    });
    let mut src = MemSource::new();
    for (t, rows) in tables.iter().zip(&rows) {
        src.insert(t, rows).unwrap();
    }
    Sides { src, tables, rows }
}

impl Sides {
    fn join(&self, keys: bool, residual: Option<Expr>, mask: u64) -> Join {
        let budget = MemoryBudget::new(1 << 28);
        let [left, right] = [0, 1].map(|i| -> BoxedOp {
            let scan = PhysicalPlan::SeqScan {
                table: self.tables[i].clone(),
                projection: vec![0, 1],
                filter: None,
            };
            crate::ops::build(&scan, &budget).unwrap()
        });
        let schema: Schema = [&left, &right]
            .iter()
            .flat_map(|o| o.schema().iter().cloned())
            .collect();
        let keys = keys.then(|| (Expr::col(0), Expr::col(0)));
        let keys = keys.into_iter().collect();
        let full = JoinKind::Full;
        Join::new(left, right, full, keys, residual, Arc::new(schema), &budget).with_hash_mask(mask)
    }

    fn rows(&self, join: &mut Join) -> Vec<Row> {
        let cx = Context {
            env: Env::default(),
            source: &self.src,
            interrupt: None,
        };
        collect(join, &cx).unwrap()
    }

    /// Every pair that `on` takes, and the rows of either side that it takes with none.
    fn model(&self, on: impl Fn(&Row, &Row) -> bool) -> Vec<Row> {
        let [l, r] = &self.rows;
        let nulls = || vec![Datum::Null; 2];
        let mut met = vec![false; r.len()];
        let mut out = Vec::new();
        for a in l {
            let before = out.len();
            for (b, met) in r.iter().zip(&mut met) {
                if on(a, b) {
                    *met = true;
                    out.push([a.clone(), b.clone()].concat());
                }
            }
            if out.len() == before {
                out.push([a.clone(), nulls()].concat());
            }
        }
        let alone = r.iter().zip(met).filter(|(_, met)| !met);
        out.extend(alone.map(|(b, _)| [nulls(), b.clone()].concat()));
        out
    }
}

fn sorted(mut rows: Vec<Row>) -> Vec<String> {
    let mut all: Vec<String> = rows.drain(..).map(|r| format!("{r:?}")).collect();
    all.sort();
    all
}

fn equal(a: &Row, b: &Row) -> bool {
    !a[0].is_null() && a[0] == b[0]
}

fn int(d: &Datum) -> i64 {
    match d {
        Datum::Int8(v) => *v,
        other => panic!("{other:?}"),
    }
}

#[test]
fn every_row_of_both_sides_comes_once_or_with_each_partner() {
    let edges = [0, 1, OUT_ROWS - 1, OUT_ROWS, OUT_ROWS + 1, 2 * OUT_ROWS + 1];
    let mut rng = Rng::new(7);
    for (i, l) in edges.into_iter().enumerate() {
        for r in edges {
            let keys = if i % 2 == 0 { 3000 } else { 40_000 };
            let s = sides([side(&mut rng, l, keys), side(&mut rng, r, keys)]);
            for mask in [u64::MAX, 0xff] {
                let got = s.rows(&mut s.join(true, None, mask));
                assert!(sorted(got) == sorted(s.model(equal)), "{l} and {r} rows");
                let less = Expr::col(1).binary(BinaryOp::Lt, Expr::col(3));
                let got = s.rows(&mut s.join(true, Some(less), mask));
                let want = s.model(|a, b| equal(a, b) && int(&a[1]) < int(&b[1]));
                assert!(sorted(got) == sorted(want), "{l} and {r} rows, a condition");
            }
        }
    }
}

#[test]
fn a_nested_loop_gives_them_too() {
    let mut rng = Rng::new(8);
    for (l, r) in [(0, 3), (3, 0), (40, 1200), (90, 50)] {
        let s = sides([side(&mut rng, l, 9), side(&mut rng, r, 9)]);
        assert_eq!(
            sorted(s.rows(&mut s.join(false, None, u64::MAX))),
            sorted(s.model(|_, _| true))
        );
        let on = Expr::col(0).binary(BinaryOp::Eq, Expr::col(2));
        assert_eq!(
            sorted(s.rows(&mut s.join(false, Some(on), u64::MAX))),
            sorted(s.model(equal)),
            "{l} and {r} rows"
        );
    }
}

/// A right side that stays is not read again, and its marks are of the new run alone.
#[test]
fn started_over_it_gives_the_same_again() {
    let mut rng = Rng::new(9);
    let s = sides([side(&mut rng, 1500, 2000), side(&mut rng, 1500, 2000)]);
    let want = sorted(s.model(equal));
    for same in [true, false] {
        let mut join = s.join(true, None, u64::MAX).repeating(Some(same));
        for _ in 0..3 {
            assert!(sorted(s.rows(&mut join)) == want);
            assert!(join.again());
        }
    }
}

/// Nothing above may ask it for some keys only: a right row would seem to have no partner.
#[test]
fn it_is_not_asked_for_some_keys() {
    let mut rng = Rng::new(10);
    let s = sides([side(&mut rng, 10, 5), side(&mut rng, 10, 5)]);
    assert!(!s.join(true, None, u64::MAX).finds(&[Some(0)]));
}

/// The marks and the rows with a null key count against the query's memory.
#[test]
fn what_it_keeps_is_charged() {
    let rows: Vec<Row> = (0..20_000)
        .map(|i| vec![Datum::Null, Datum::Int8(i)])
        .collect();
    let s = sides([Vec::new(), rows]);
    let scan = |i: usize| {
        Box::new(PhysicalPlan::SeqScan {
            table: s.tables[i].clone(),
            projection: vec![0, 1],
            filter: None,
        })
    };
    let plan = PhysicalPlan::HashJoin {
        left: scan(0),
        right: scan(1),
        kind: JoinKind::Full,
        keys: vec![(Expr::col(0), Expr::col(0))],
        residual: None,
    };
    let cx = Context {
        env: Env::default(),
        source: &s.src,
        interrupt: None,
    };
    let run = |bytes| {
        let budget = MemoryBudget::new(bytes);
        crate::ops::build(&plan, &budget).and_then(|mut op| collect(op.as_mut(), &cx))
    };
    assert_eq!(run(1 << 24).unwrap().len(), 20_000);
    let e = run(100_000).unwrap_err();
    assert_eq!(e.state, crate::error::SqlState::OutOfMemory);
}
