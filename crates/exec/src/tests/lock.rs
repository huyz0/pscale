//! Rows that are locked: some are gone by then or changed, against a model that takes one row at a
//! time.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use crate::batch::{BATCH_ROWS, Batch};
use crate::error::Result;
use crate::expr::{BinaryOp, Expr};
use crate::memory::MemoryBudget;
use crate::ops::{Found, KeyEnd, Ready, RowCursor, Run, Settings, TableSource, ToLock};
use crate::plan::{
    IfHeld, IndexRef, InitValue, JoinKind, Leaf, LookAgain, PhysicalPlan, Query, RowLock, Strength,
    TableRef,
};
use crate::row::encode;
use crate::testgen::source::MemSource;
use crate::types::{Datum, Field, SqlType};

const ROWS: i64 = 3 * BATCH_ROWS as i64 + 17;

/// `t (a primary key, b)` and `u (x primary key, y)`.
fn table(id: u64) -> TableRef {
    let names = if id == 1 { ["a", "b"] } else { ["x", "y"] };
    TableRef {
        id,
        name: if id == 1 { "t" } else { "u" }.into(),
        short: None,
        scan: 0,
        heap: 0,
        alias: None,
        columns: vec![
            Field::new(names[0], SqlType::INT8, false),
            Field::new(names[1], SqlType::INT8, true),
        ],
        primary_key: vec![0],
    }
}

fn scan(id: u64) -> Box<PhysicalPlan> {
    Box::new(PhysicalPlan::SeqScan {
        table: table(id),
        projection: vec![0, 1],
        filter: None,
    })
}

/// What has become of a row of `t`.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Now {
    Same,
    Gone,
    /// Its `b`.
    Changed(i64),
}

/// Tables of which others changed rows after the query's snapshot.
struct Changing {
    tables: MemSource,
    now: BTreeMap<i64, Now>,
    /// The keys that were asked for, in order, and how many of them were locked.
    asked: Arc<Mutex<(Vec<i64>, usize)>>,
}

impl TableSource for Changing {
    fn scan(&self, table: &TableRef) -> Result<Box<dyn RowCursor + Send>> {
        self.tables.scan(table)
    }

    fn get(&self, table: &TableRef, key: &[Datum], row: &mut Vec<u8>) -> Result<bool> {
        self.tables.get(table, key, row)
    }

    fn range(
        &self,
        table: &TableRef,
        index: &IndexRef,
        lo: Option<KeyEnd<'_>>,
        hi: Option<KeyEnd<'_>>,
    ) -> Result<Box<dyn RowCursor + Send>> {
        self.tables.range(table, index, lo, hi)
    }

    fn lock(&self, of: ToLock<'_>, want: usize) -> Result<Vec<Found>> {
        let mut found = Vec::new();
        let asked = &mut *self.asked.lock().unwrap();
        let mut left = want;
        for &r in of.rows {
            if left == 0 {
                break;
            }
            let Datum::Int8(a) = of.columns[of.lock.key[0]].datum(r as usize) else {
                panic!("a key without a value");
            };
            asked.0.push(a);
            found.push(match self.now.get(&a).copied().unwrap_or(Now::Same) {
                Now::Same => Found::Same,
                Now::Gone => Found::Gone,
                Now::Changed(b) => Found::Changed([a, b].map(i64::to_be_bytes).concat()),
            });
            let locked = usize::from(found.last() != Some(&Found::Gone));
            asked.1 += locked;
            left -= locked;
        }
        Ok(found)
    }

    /// The key that a row has now is made of the row.
    fn locked(&self, lock: &RowLock, key: &[u8], row: &mut Vec<u8>) -> Result<bool> {
        let ints = key.as_chunks().0.iter().map(|b| i64::from_be_bytes(*b));
        let all: Vec<Datum> = ints.map(Datum::Int8).collect();
        row.clear();
        encode(&all, &lock.table.columns, row)?;
        Ok(true)
    }
}

fn int8(v: i64) -> Expr {
    Expr::lit(Datum::Int8(v))
}

/// A fixed mix of what may happen to rows, and none to most batches if `rare`.
fn changes(seed: u64, rare: bool) -> BTreeMap<i64, Now> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut next = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x >> 8) as i64
    };
    let one = |a| {
        let (what, b) = (next() % if rare { 900 } else { 5 }, next() % 100);
        match what {
            0 => (a, Now::Gone),
            1 => (a, Now::Changed(b)),
            _ => (a, Now::Same),
        }
    };
    (0..ROWS).map(one).collect()
}

type Row = Vec<Datum>;
type Asked = (Vec<i64>, usize);

/// `input` with `t`'s rows locked, `again` over its `leaves` for changed ones.
fn lock_rows(input: PhysicalPlan, (leaves, again): (Vec<Leaf>, PhysicalPlan)) -> PhysicalPlan {
    PhysicalPlan::LockRows {
        input: Box::new(input),
        locks: vec![RowLock {
            table: table(1),
            key: vec![0],
            strength: Strength::Update,
            held: IfHeld::Wait,
            leaf: 0,
        }],
        again: Box::new(LookAgain {
            leaves,
            plan: again,
        }),
    }
}

/// The rows of [`lock_rows`].
fn run(
    input: PhysicalPlan,
    of: (Vec<Leaf>, PhysicalPlan),
    now: &BTreeMap<i64, Now>,
    limit: Option<(i64, i64)>,
) -> (Vec<Row>, Asked) {
    let works = of.0.len();
    run_plan(lock_rows(input, of), works, now, limit)
}

/// The rows of `root`, whose locks look at changed rows in so many `works`.
fn run_plan(
    mut root: PhysicalPlan,
    works: usize,
    now: &BTreeMap<i64, Now>,
    limit: Option<(i64, i64)>,
) -> (Vec<Row>, Asked) {
    let mut tables = MemSource::new();
    let rows = |f: &dyn Fn(i64) -> Option<[i64; 2]>| -> Vec<Row> {
        let row = |[a, b]: [i64; 2]| vec![Datum::Int8(a), Datum::Int8(b)];
        (0..ROWS).filter_map(f).map(row).collect()
    };
    let t = rows(&|a| Some([a, before(a)]));
    tables.insert(&table(1), &t).unwrap();
    let u = rows(&|x| (x % 3 != 0).then_some([x, x * 10]));
    tables.insert(&table(2), &u).unwrap();
    if let Some((offset, limit)) = limit {
        root = PhysicalPlan::Limit {
            input: Box::new(root),
            limit: Some(int8(limit)),
            offset: Some(int8(offset)),
        };
    }
    let work = |n| match n {
        0 => table(1).columns,
        _ => {
            let there = Field::new("there", SqlType::BOOL, false);
            [&table(2).columns[..], &[there]].concat()
        }
    };
    let query = Query {
        init: (0..works).map(|n| InitValue::Work(work(n))).collect(),
        root,
    };
    let budget = MemoryBudget::new(4 << 20);
    let settings = Settings {
        params: Default::default(),
        style: Default::default(),
        now: None,
        session: None,
        budget: budget.clone(),
        interrupt: None,
        helpers: None,
        watch: None,
        learns: None,
    };
    let asked = Arc::default();
    let source = Changing {
        tables,
        now: now.clone(),
        asked: Arc::clone(&asked),
    };
    let ready = Arc::new(Ready::new(query));
    assert_eq!(ready.locks(), [(1, Strength::Update)]);
    let mut run = Run::new(ready, settings, Arc::new(source)).unwrap();
    let (mut out, mut batch) = (Vec::new(), Batch::empty());
    while run.next(&mut batch).unwrap() {
        out.extend((0..batch.rows()).map(|i| batch.row(i)));
    }
    drop(run);
    let asked = std::mem::take(&mut *asked.lock().unwrap());
    (out, asked)
}

/// `b` of the row `a` as the query's snapshot has it.
fn before(a: i64) -> i64 {
    a * 7 % 100
}

fn is_less(column: usize, than: i64) -> Expr {
    Expr::col(column).binary(BinaryOp::Lt, int8(than))
}

/// `select a, b, a + b from t where b < 60`.
fn sums(input: Box<PhysicalPlan>) -> PhysicalPlan {
    let sum = Expr::col(0).binary(BinaryOp::Add, Expr::col(1));
    let filter = PhysicalPlan::Filter {
        input,
        predicate: is_less(1, 60),
    };
    PhysicalPlan::Project {
        input: Box::new(filter),
        exprs: [Expr::col(0), Expr::col(1), sum]
            .into_iter()
            .map(|e| (e, String::new()))
            .collect(),
    }
}

#[test]
fn a_changed_row_is_computed_again_and_one_that_is_gone_left_out() {
    for (seed, rare) in [(1, false), (2, true), (3, true), (4, false)] {
        let now = changes(seed, rare);
        let leaf = Leaf {
            work: 0,
            columns: vec![0, 1],
            stored: vec![0, 1],
            found: None,
        };
        let one = Box::new(PhysicalPlan::Common {
            index: 0,
            schema: table(1).columns,
            called: None,
        });
        let mut all = Vec::new();
        let mut keys = Vec::new();
        for a in (0..ROWS).filter(|a| before(*a) < 60) {
            keys.push(a);
            let b = match now[&a] {
                Now::Same => before(a),
                Now::Changed(b) if b < 60 => b,
                _ => {
                    all.push(None);
                    continue;
                }
            };
            all.push(Some(vec![
                Datum::Int8(a),
                Datum::Int8(b),
                Datum::Int8(a + b),
            ]));
        }
        let given: Vec<Row> = all.iter().flatten().cloned().collect();
        let go = |limit| {
            let plan = (vec![leaf.clone()], sums(one.clone()));
            run(sums(scan(1)), plan, &now, limit)
        };
        let (rows, asked) = go(None);
        assert_eq!(rows, given, "{seed}");
        assert_eq!(asked.0, keys, "{seed}");
        for (offset, limit) in [(0, 0), (0, 1), (3, 5), (0, 700), (1_500, 900), (0, 9_999)] {
            let (rows, asked) = go(Some((offset, limit)));
            let want = given.iter().skip(offset as usize).take(limit as usize);
            assert!(rows.iter().eq(want), "{seed}: {offset}, {limit}");
            // Those that are given or skipped, and before them changed ones that are not of the
            // query's any more.
            let last = (offset + limit) as usize;
            let mut left = if limit == 0 { 0 } else { last };
            let mut most = 0;
            for row in &all {
                if left == 0 {
                    break;
                }
                left -= usize::from(row.is_some());
                most += 1;
            }
            assert!(asked.0.len() <= most, "{seed}: {offset}, {limit}");
            assert_eq!(asked.0, keys[..asked.0.len()], "in order, each once");
        }
    }
}

/// A filter between the `LIMIT` and the locks may pass over any row: each is locked when it is asked for.
#[test]
fn no_row_is_locked_ahead_of_a_filter() {
    let now = (0..ROWS).map(|a| (a, Now::Same)).collect();
    let locks = |input| {
        let leaf = Leaf {
            work: 0,
            columns: vec![0, 1],
            stored: vec![0, 1],
            found: None,
        };
        let one = PhysicalPlan::Common {
            index: 0,
            schema: table(1).columns,
            called: None,
        };
        lock_rows(input, (vec![leaf], one))
    };
    let filtered = PhysicalPlan::Filter {
        input: Box::new(locks(*scan(1))),
        predicate: is_less(1, 10),
    };
    let (rows, asked) = run_plan(filtered, 1, &now, Some((0, 5)));
    let last = (0..ROWS).filter(|a| before(*a) < 10).nth(4).unwrap();
    assert_eq!(rows.len(), 5);
    assert_eq!(asked.0, (0..=last).collect::<Vec<_>>());
}

/// `t left join u on a = x and b < 60`.
fn joined(left: Box<PhysicalPlan>, right: Box<PhysicalPlan>) -> PhysicalPlan {
    PhysicalPlan::HashJoin {
        left,
        right,
        kind: JoinKind::Left,
        keys: vec![(Expr::col(0), Expr::col(0))],
        residual: Some(is_less(1, 60)),
    }
}

#[test]
fn what_a_changed_row_was_joined_to_stays() {
    let there = |input| {
        let mut exprs: Vec<_> = (0..2).map(|c| (Expr::col(c), String::new())).collect();
        exprs.push((Expr::lit(Datum::Bool(true)), "there".into()));
        Box::new(PhysicalPlan::Project { input, exprs })
    };
    let one = |index, schema| {
        Box::new(PhysicalPlan::Common {
            index,
            schema,
            called: None,
        })
    };
    for seed in 5..9 {
        let now = changes(seed, seed % 2 == 0);
        let leaves = vec![
            Leaf {
                work: 0,
                columns: vec![0, 1],
                stored: vec![0, 1],
                found: None,
            },
            Leaf {
                work: 1,
                columns: vec![2, 3, 4],
                stored: vec![],
                found: Some(4),
            },
        ];
        let field = Field::new("there", SqlType::BOOL, false);
        let of_u = [&table(2).columns[..], &[field]].concat();
        let again = joined(one(0, table(1).columns), one(1, of_u));
        let (rows, _) = run(joined(scan(1), there(scan(2))), (leaves, again), &now, None);
        let want = (0..ROWS).filter_map(|a| {
            let met = |b: i64| a % 3 != 0 && b < 60;
            let (b, met) = match now[&a] {
                Now::Same => (before(a), met(before(a))),
                Now::Gone => return None,
                // What it did not meet then it does not meet now.
                Now::Changed(b) => (b, met(before(a)) && met(b)),
            };
            let mut row = vec![Datum::Int8(a), Datum::Int8(b)];
            row.extend(match met {
                true => [Datum::Int8(a), Datum::Int8(a * 10), Datum::Bool(true)],
                false => [Datum::Null, Datum::Null, Datum::Null],
            });
            Some(row)
        });
        let mut rows = rows;
        // A join gives the rows without a match when it likes.
        rows.sort_by_key(|r| match r[0] {
            Datum::Int8(a) => a,
            _ => -1,
        });
        let want: Vec<Row> = want.collect();
        assert_eq!(rows.len(), want.len(), "{seed}");
        for (ours, model) in rows.iter().zip(&want) {
            assert_eq!(ours, model, "{seed}");
        }
    }
}
