//! What a long scan tells its session when a join or a sort above it wants few of its rows.

mod common;

use std::sync::Arc;

use common::crew::{Simulated, eager};
use common::heard::{Listener, listens, listens_to};
use pscale_exec::batch::{BATCH_ROWS, Batch, Column};
use pscale_exec::expr::{BinaryOp, Expr};
use pscale_exec::memory::MemoryBudget;
use pscale_exec::ops::{Context, Helpers, Lacked, Ready, Run, Settings, build};
use pscale_exec::plan::{JoinKind, PhysicalPlan, Query, SortKey, TableRef};
use pscale_exec::scalar::eval::Env;
use pscale_exec::scalar::session::{Scanned, Session};
use pscale_exec::testgen::source::MemSource;
use pscale_exec::types::{Datum, Field, SqlType};

const ROWS: i64 = 100_000;

fn table() -> TableRef {
    TableRef {
        id: 7,
        name: "t".into(),
        alias: None,
        columns: ["k", "g", "n"]
            .map(|c| Field::new(c, SqlType::INT8, false))
            .into(),
        primary_key: vec![0],
        short: None,
        heap: 0,
        scan: 0,
    }
}

/// `g` is one of 100 values and `n` one of 7.
fn source() -> MemSource {
    source_of(ROWS)
}

fn source_of(rows: i64) -> MemSource {
    let mut s = MemSource::new();
    let row = |k: i64| vec![Datum::Int8(k), Datum::Int8(k % 100), Datum::Int8(k % 7)];
    let rows: Vec<_> = (0..rows).map(row).collect();
    s.insert(&table(), &rows).unwrap();
    s
}

fn literal(value: i64) -> Expr {
    Expr::lit(Datum::Int8(value))
}

fn below(column: usize, value: i64) -> Expr {
    Expr::Binary {
        op: BinaryOp::Lt,
        left: Box::new(Expr::Column(column)),
        right: Box::new(literal(value)),
    }
}

/// `n` and `g` of each row that passes the filter.
fn scan(filter: Option<Expr>) -> PhysicalPlan {
    PhysicalPlan::SeqScan {
        table: table(),
        projection: vec![2, 1],
        filter,
    }
}

/// The sums of what was told while `root` ran, and how many rows it gave. An index would stand for `test` of
/// the filter, or for all of it.
fn told(root: PhysicalPlan, test: Option<Expr>, helpers: Option<Helpers>) -> (Scanned, usize) {
    let (listener, session) = listens(Some(test));
    told_by(root, (&listener, session), helpers)
}

fn running(root: PhysicalPlan, session: Session, helpers: Option<Helpers>) -> Run {
    let settings = Settings {
        params: [].into(),
        style: Default::default(),
        now: None,
        session: Some(Arc::new(session)),
        budget: MemoryBudget::new(1 << 30),
        interrupt: None,
        helpers,
        watch: None,
        learns: None,
    };
    let query = Query { init: vec![], root };
    Run::new(Arc::new(Ready::new(query)), settings, Arc::new(source())).unwrap()
}

fn told_by(
    root: PhysicalPlan,
    (listener, session): (&Listener, Session),
    helpers: Option<Helpers>,
) -> (Scanned, usize) {
    let mut run = running(root, session, helpers);
    let (mut b, mut rows) = (Batch::empty(), 0);
    while run.next(&mut b).unwrap() {
        rows += b.rows();
    }
    drop(run);
    let all = std::mem::take(&mut *listener.told.lock().unwrap());
    assert!(all.len() <= 1, "{all:?}");
    let sum = all.first().copied().unwrap_or_default();
    (sum, rows)
}

/// The rows of a scan whose `g` is one of `keys`.
fn join(filter: Option<Expr>, keys: &[i64]) -> PhysicalPlan {
    let keys = PhysicalPlan::Values {
        schema: vec![Field::new("x", SqlType::INT8, false)],
        rows: keys.iter().map(|k| vec![literal(*k)]).collect(),
    };
    PhysicalPlan::HashJoin {
        left: Box::new(scan(filter)),
        right: Box::new(keys),
        kind: JoinKind::Inner,
        keys: vec![(Expr::Column(1), Expr::Column(0))],
        residual: None,
    }
}

fn is_about(n: u64, want: u64) {
    assert!(n.abs_diff(want) * 5 <= want, "{n}, not about {want}");
}

#[test]
fn a_join_finds_the_rows_with_its_keys() {
    let (told, rows) = told(join(None, &[3, 50, 51]), None, None);
    assert_eq!(rows, 3_000);
    assert_eq!((told.ends, told.keys), (1, 3));
    // The join has read two batches at most before it knew its keys.
    assert!(told.read > 97_000 && told.read <= 100_000, "{told:?}");
    is_about(told.found, 3_000);
}

#[test]
fn what_the_filter_leaves_is_found_by_the_keys_too() {
    // The index would stand for all of the filter, and for none of it.
    for (test, want) in [(None, 1_000), (Some(Expr::lit(Datum::Bool(true))), 2_000)] {
        let filter = below(0, ROWS / 2);
        let (told, rows) = told(join(Some(filter), &[3, 50]), test, None);
        assert_eq!((rows, told.read), (1_000, 100_000));
        is_about(told.found, want);
    }
}

#[test]
fn a_projection_names_the_columns_of_the_scan() {
    // `g`, 1, `n`, the other way round.
    let swapped = |input| PhysicalPlan::Project {
        input: Box::new(input),
        exprs: vec![
            (Expr::Column(1), "g".to_string()),
            (literal(1), "one".to_string()),
            (Expr::Column(0), "n".to_string()),
        ],
    };
    let of = |root| {
        let (listener, session) = listens(Some(None));
        told_by(root, (&listener, session), None);
        // What the keys cost is known at the end.
        assert!(*listener.times.lock().unwrap() <= 1);
        std::mem::take(&mut *listener.wanted.lock().unwrap())
    };
    for (column, want) in [(0, vec![1]), (2, vec![2])] {
        let mut plan = join(None, &[3]);
        if let PhysicalPlan::HashJoin { left, keys, .. } = &mut plan {
            **left = swapped(scan(None));
            keys[0].0 = Expr::Column(column);
        }
        assert_eq!(of(plan), [(want, 0)]);
    }
    for (column, asked) in [(0, true), (1, false)] {
        let plan = PhysicalPlan::Limit {
            input: Box::new(PhysicalPlan::Sort {
                input: Box::new(swapped(scan(None))),
                keys: vec![SortKey::asc(Expr::Column(column))],
            }),
            limit: Some(literal(10)),
            offset: None,
        };
        assert_eq!(!of(plan).is_empty(), asked);
    }
}

#[test]
fn rows_that_the_scan_dropped_have_no_key() {
    // Three in four are kept, and lie where they were.
    let filter = below(1, 76);
    let (told, _) = told(join(Some(filter), &[3, 50]), None, None);
    is_about(told.found, 2_000);
}

#[test]
fn batches_without_rows_are_not_tried() {
    // Neither the first batch after the scan got long nor the next that is due has any. The join names its
    // keys once it sees a row, when the scan has told of what no key was known for.
    let filter = Expr::And(vec![
        Expr::Binary {
            op: BinaryOp::Ge,
            left: Box::new(Expr::Column(0)),
            right: Box::new(literal(40_000)),
        },
        below(0, 66_000),
    ]);
    let (listener, session) = listens(Some(None));
    let mut run = running(join(Some(filter), &[3, 50]), session, None);
    let mut b = Batch::empty();
    while run.next(&mut b).unwrap() {}
    let told = listener.told.lock().unwrap();
    assert_eq!(told.len(), 2);
    assert_eq!((told[0].found, told[0].read + told[1].read), (0, 100_000));
    is_about(told[1].found, 520);
}

/// The rows of a scan whose `g` and `n` are one of `pairs`.
fn join_of_two(pairs: impl Iterator<Item = (i64, i64)>) -> PhysicalPlan {
    let keys = PhysicalPlan::Values {
        schema: ["x", "y"]
            .map(|c| Field::new(c, SqlType::INT8, false))
            .into(),
        rows: pairs.map(|(g, n)| vec![literal(g), literal(n)]).collect(),
    };
    PhysicalPlan::HashJoin {
        left: Box::new(scan(None)),
        right: Box::new(keys),
        kind: JoinKind::Inner,
        keys: vec![
            (Expr::Column(1), Expr::Column(0)),
            (Expr::Column(0), Expr::Column(1)),
        ],
        residual: None,
    }
}

#[test]
fn every_part_of_a_key_counts() {
    let (one, rows) = told(join_of_two((0..50).map(|g| (g, 1))), None, None);
    is_about(rows as u64, 7_143);
    is_about(one.found, 7_143);
    // Of 50 and of 7 values, but only so many pairs of them.
    let (pairs, rows) = told(join_of_two((0..50).map(|g| (g, g % 7))), None, None);
    is_about(rows as u64, 7_143);
    is_about(pairs.found, 7_143);
    // A part that is computed is of no index, and counts for nothing.
    let mut computed = join_of_two((0..50).map(|g| (g, 1)));
    if let PhysicalPlan::HashJoin { keys, .. } = &mut computed {
        keys[1].0 = Expr::Binary {
            op: BinaryOp::Add,
            left: Box::new(Expr::Column(0)),
            right: Box::new(literal(1)),
        };
    }
    is_about(told(computed, None, None).0.found, 50_000);
}

/// A scan of `n` and `g` of a table of `rows` rows with a filter that lets all through, in `runs` that are each told of these, as what a join lacks of
/// an output column: how many keys. The last thing it told.
fn lacking(rows: i64, runs: &[&[(Option<usize>, i64)]]) -> Scanned {
    let (source, (listener, session)) = (source_of(rows), listens(Some(None)));
    let env = Env {
        session: Some(&session),
        ..Env::default()
    };
    let cx = Context {
        env,
        source: &source,
        interrupt: None,
    };
    let mut op = build(&scan(Some(below(0, rows))), &MemoryBudget::new(1 << 30)).unwrap();
    for (i, lacks) in runs.iter().enumerate() {
        assert!(i == 0 || op.again());
        let of =
            |(column, n): &(Option<usize>, i64)| (*column, *n, Arc::new(Lacked::new(*n as u64)));
        let of: Vec<_> = lacks.iter().map(of).collect();
        for (column, _, keys) in &of {
            op.lacks(&[*column], keys);
        }
        let mut b = Batch::empty();
        while op.next(&cx, &mut b).unwrap() {
            for (_, n, keys) in &of {
                let mut column = Column::with_capacity(SqlType::INT8, 0).unwrap();
                (0..*n).for_each(|k| column.push(&Datum::Int8(k)).unwrap());
                keys.answer(&[column]);
            }
        }
    }
    let told = listener.told.lock().unwrap();
    assert!(told.len() <= 1);
    told.first().copied().unwrap_or_default()
}

#[test]
fn of_two_joins_the_one_with_fewer_keys_counts() {
    let keys = |lacks: &[_]| lacking(ROWS, &[lacks]).keys;
    assert_eq!(keys(&[(Some(1), 3), (Some(1), 1)]), 1);
    assert_eq!(keys(&[(Some(1), 1), (Some(1), 3)]), 1);
    assert_eq!(keys(&[(Some(1), 3)]), 3);
    // Of a value that is computed above the scan.
    assert_eq!(keys(&[(None, 3)]), 1);
}

#[test]
fn a_part_of_another_table_is_left_out_of_the_key() {
    // The key of the upper join is a value of the lower one's right side, or a computed one, and `n`.
    let lower = join(None, &(0..100).collect::<Vec<_>>());
    let computed = PhysicalPlan::Project {
        input: Box::new(scan(None)),
        exprs: vec![
            (Expr::Column(0), "n".to_string()),
            (Expr::Column(1), "g".to_string()),
            (literal(50), "fifty".to_string()),
        ],
    };
    // All rows with the first part, and one in 100.
    for (left, matching) in [(lower, 143), (computed, 14_286)] {
        let pair = PhysicalPlan::Values {
            schema: ["x", "y"]
                .map(|c| Field::new(c, SqlType::INT8, false))
                .into(),
            rows: vec![vec![literal(50), literal(1)]],
        };
        let plan = PhysicalPlan::HashJoin {
            left: Box::new(left),
            right: Box::new(pair),
            kind: JoinKind::Inner,
            keys: vec![
                (Expr::Column(2), Expr::Column(0)),
                (Expr::Column(0), Expr::Column(1)),
            ],
            residual: None,
        };
        let (told, rows) = told(plan, None, None);
        is_about(rows as u64, matching);
        assert_eq!((told.ends, told.keys), (1, 1));
        is_about(told.found, 14_286);
    }
}

#[test]
fn each_run_has_its_own_keys() {
    let (two, many) = ([(Some(1), 2)], [(Some(1), 50)]);
    let told = lacking(ROWS, &[&two, &many]);
    assert_eq!((told.read, told.ends, told.keys), (200_000, 2, 52));
    is_about(told.found, 52_000);
    // Of another column than the index was named for.
    let other = [(Some(0), 7)];
    let told = lacking(ROWS, &[&two, &other]);
    assert_eq!((told.read, told.ends, told.keys), (100_000, 1, 2));
    // A join that asks for none reads all, whatever index there is; and once more with keys.
    let told = lacking(ROWS, &[&many, &[]]);
    assert_eq!((told.read, told.ends, told.keys), (100_000, 1, 50));
    is_about(told.found, 50_000);
    let told = lacking(ROWS, &[&many, &[], &two]);
    assert_eq!((told.read, told.ends, told.keys), (200_000, 2, 52));
    // Short ones, that are only long together.
    let told = lacking(3_000, &[&two, &[], &two]);
    assert_eq!((told.read, told.ends, told.keys), (6_000, 2, 4));
    let told = lacking(3_000, &[&[], &two, &two]);
    assert_eq!((told.read, told.ends, told.keys), (6_000, 2, 4));
}

#[test]
fn keys_are_made_for_a_long_scan_alone() {
    // Two batches, and one more.
    for (rows, asked) in [(4_096, false), (4_097, true)] {
        let keys = Arc::new(Lacked::new(1));
        let (listener, session) = listens(Some(None));
        let env = Env {
            session: Some(&session),
            ..Env::default()
        };
        let source = source();
        let cx = Context {
            env,
            source: &source,
            interrupt: None,
        };
        let mut op = build(&scan(None), &MemoryBudget::new(1 << 30)).unwrap();
        op.lacks(&[Some(1)], &keys);
        let (mut b, mut n) = (Batch::empty(), 0);
        while n < rows {
            assert!(op.next(&cx, &mut b).unwrap());
            n += b.rows();
        }
        assert_eq!(
            (keys.is_asked(), listener.asked.lock().unwrap().len()),
            (asked, asked as usize)
        );
    }
}

#[test]
fn keys_that_come_after_it_told_are_counted_from_then_on() {
    let (source, (listener, session)) = (source(), listens(Some(None)));
    let env = Env {
        session: Some(&session),
        ..Env::default()
    };
    let cx = Context {
        env,
        source: &source,
        interrupt: None,
    };
    let filter = Some(below(0, ROWS));
    let mut op = build(&scan(filter), &MemoryBudget::new(1 << 30)).unwrap();
    let mut b = Batch::empty();
    // A run that is cut short, and one that has told half way.
    assert!(op.next(&cx, &mut b).unwrap() && op.again());
    while listener.told.lock().unwrap().is_empty() {
        assert!(op.next(&cx, &mut b).unwrap());
    }
    op.lacks(&[Some(1)], &Arc::new(Lacked::new(5)));
    while op.next(&cx, &mut b).unwrap() {}
    let told = listener.told.lock().unwrap();
    assert_eq!(told.len(), 2);
    assert_eq!(told[0].read + told[1].read, BATCH_ROWS as u64 + ROWS as u64);
    assert_eq!((told[1].ends, told[1].keys), (1, 5));
}

#[test]
fn helpers_know_the_keys() {
    let mut most = 0;
    for seed in 0..8 {
        let helpers = Some(eager(Simulated::new(seed) as _));
        let (told, rows) = told(join(None, &[3, 50, 51]), None, helpers);
        assert_eq!((rows, told.ends), (3_000, 1));
        assert!(told.found * 20 <= told.read, "{told:?}");
        most = most.max(told.read);
    }
    assert!(most > ROWS as u64 * 9 / 10);
}

/// The first 10 rows of a scan by `g`.
fn first(filter: Option<Expr>) -> PhysicalPlan {
    PhysicalPlan::Limit {
        input: Box::new(PhysicalPlan::Sort {
            input: Box::new(scan(filter)),
            keys: vec![SortKey::asc(Expr::Column(1))],
        }),
        limit: Some(literal(10)),
        offset: None,
    }
}

#[test]
fn an_order_is_read_until_there_are_enough() {
    let (all, rows) = told(first(None), None, None);
    assert_eq!((rows, all.read, all.found, all.ends), (10, 100_000, 10, 1));
    // Half of those that it gives in order pass the filter, or are all it finds.
    let (half, _) = told(
        first(Some(below(0, ROWS / 2))),
        Some(Expr::lit(Datum::Bool(true))),
        None,
    );
    assert_eq!(half.read, 100_000);
    is_about(half.found, 20);
    let (served, _) = told(first(Some(below(0, ROWS / 2))), None, None);
    assert_eq!(served.found, 10);
    // Where most of the order goes by before one passes.
    let late = Expr::Binary {
        op: BinaryOp::Ge,
        left: Box::new(Expr::Column(0)),
        right: Box::new(literal(ROWS * 9 / 10)),
    };
    let every = Some(Expr::lit(Datum::Bool(true)));
    is_about(told(first(Some(late)), every.clone(), None).0.found, 100);
    // Five rows pass: it reads all, and not more.
    let few = told(first(Some(below(0, 5))), every, None).0;
    assert_eq!(few.found, few.read);
}

#[test]
fn an_index_in_another_order_is_read_to_its_end() {
    let (listener, session) = listens_to(Some(None), true);
    let told = told_by(first(Some(below(0, ROWS / 2))), (&listener, session), None).0;
    assert_eq!(told.found, 50_000);
    assert_eq!(*listener.wanted.lock().unwrap(), [(vec![], 1)]);
}
