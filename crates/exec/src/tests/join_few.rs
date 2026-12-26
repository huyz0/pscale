//! Joins of a few rows to a table that has an index on the join's key: what is read of the table.

use std::sync::Mutex;

use super::join::{keyed, scan, sorted};
use super::ops::table;
use crate::error::Result;
use crate::expr::{BinaryOp, Expr, UnaryOp};
use crate::func::Func;
use crate::memory::MemoryBudget;
use crate::ops::{Context, KeyEnd, RowCursor, TableSource, build, collect};
use crate::plan::{IndexRef, JoinKind, KeyBound, PhysicalPlan, TableRef};
use crate::scalar::eval::Env;
use crate::testgen::source::MemSource;
use crate::types::{Datum, Field, SqlType};

/// Rows of a large table.
const LARGE: i64 = 5_000;

/// Notes the scans of whole tables and the keys looked up, by table.
struct Noting {
    source: MemSource,
    scans: Mutex<Vec<u64>>,
    probes: Mutex<Vec<(u64, usize)>>,
}

impl TableSource for Noting {
    fn scan(&self, table: &TableRef) -> Result<Box<dyn RowCursor + Send>> {
        self.scans.lock().unwrap().push(table.id);
        self.source.scan(table)
    }

    fn get(&self, table: &TableRef, key: &[Datum], row: &mut Vec<u8>) -> Result<bool> {
        self.source.get(table, key, row)
    }

    fn range(
        &self,
        table: &TableRef,
        index: &IndexRef,
        lo: Option<KeyEnd<'_>>,
        hi: Option<KeyEnd<'_>>,
    ) -> Result<Box<dyn RowCursor + Send>> {
        self.source.range(table, index, lo, hi)
    }

    fn probe(
        &self,
        table: &TableRef,
        index: &IndexRef,
        keys: &[Vec<Datum>],
    ) -> Result<Box<dyn RowCursor + Send>> {
        self.probes.lock().unwrap().push((table.id, keys.len()));
        self.source.probe(table, index, keys)
    }
}

/// Table `id` with columns `k` and `v`, the key and `k % 100`.
fn numbers(source: &mut MemSource, id: u64, keys: impl Iterator<Item = Option<i64>>) -> TableRef {
    let mut t = table(vec![
        Field::new("k", SqlType::INT8, true),
        Field::new("v", SqlType::INT8, true),
    ]);
    t.id = id;
    let value = |v: Option<i64>| v.map_or(Datum::Null, Datum::Int8);
    let rows: Vec<_> = keys
        .map(|k| vec![value(k), value(k.map(|k| k % 100))])
        .collect();
    source.insert(&t, &rows).unwrap();
    t
}

fn join(left: PhysicalPlan, right: PhysicalPlan, kind: JoinKind) -> PhysicalPlan {
    PhysicalPlan::HashJoin {
        left: Box::new(left),
        right: Box::new(right),
        kind,
        keys: vec![(Expr::col(0), Expr::col(0))],
        residual: None,
    }
}

/// How many rows `plan` gives, the tables it scans and the keys it looks up.
fn read(source: MemSource, plan: &PhysicalPlan) -> (usize, Vec<u64>, Vec<(u64, usize)>) {
    let source = Noting {
        source,
        scans: Mutex::default(),
        probes: Mutex::default(),
    };
    let cx = Context {
        env: Env::default(),
        source: &source,
        interrupt: None,
    };
    let mut op = build(plan, &MemoryBudget::new(1 << 26)).unwrap();
    let rows = sorted(collect(op.as_mut(), &cx).unwrap()).len();
    (
        rows,
        source.scans.into_inner().unwrap(),
        source.probes.into_inner().unwrap(),
    )
}

#[test]
fn a_few_rows_look_up_the_keys_of_a_large_table() {
    let few = || [Some(7), None, Some(4_000), Some(7), Some(9_999)].into_iter();
    for (kind, rows) in [
        (JoinKind::Inner, 3),
        (JoinKind::Left, 5),
        (JoinKind::Semi, 3),
        (JoinKind::Anti, 2),
    ] {
        let mut source = MemSource::new();
        let small = numbers(&mut source, 1, few());
        let large = numbers(&mut source, 2, (0..LARGE).map(Some));
        let got = read(source, &join(scan(&small), keyed(&large), kind));
        assert_eq!(got, (rows, vec![1], vec![(2, 4)]), "{kind:?}");
    }
    for (kind, rows) in [(JoinKind::Inner, 3), (JoinKind::Semi, 2)] {
        let mut source = MemSource::new();
        let small = numbers(&mut source, 1, few());
        let large = numbers(&mut source, 2, (0..LARGE).map(Some));
        let got = read(source, &join(keyed(&large), scan(&small), kind));
        assert_eq!(got, (rows, vec![1], vec![(2, 4)]), "{kind:?}");
    }
}

/// `NOT IN` asks whether its right side has a null: one that no key finds takes every row.
#[test]
fn not_in_reads_its_right_side_whole() {
    for (null, rows) in [(false, 1), (true, 0)] {
        let mut source = MemSource::new();
        let small = numbers(&mut source, 1, [Some(7), Some(9_999)].into_iter());
        let nulls = null.then_some(None).into_iter();
        let large = numbers(&mut source, 2, (0..LARGE).map(Some).chain(nulls));
        let got = read(source, &join(scan(&small), keyed(&large), JoinKind::NotIn));
        assert_eq!(got, (rows, vec![1, 2], vec![]), "a null: {null}");
    }
}

/// Rows without a match on the left are wanted too.
#[test]
fn a_left_side_kept_whole_is_read_whole() {
    for (kind, rows) in [(JoinKind::Left, 5_000), (JoinKind::Anti, 4_999)] {
        let mut source = MemSource::new();
        let small = numbers(&mut source, 1, [Some(7)].into_iter());
        let large = numbers(&mut source, 2, (0..LARGE).map(Some));
        let got = read(source, &join(keyed(&large), scan(&small), kind));
        assert_eq!(got, (rows, vec![2, 1], vec![]), "{kind:?}");
    }
}

#[test]
fn many_rows_or_a_small_table_are_joined_by_a_scan() {
    // As many keys as a batch has, and one more.
    let of = |n: usize| {
        let mut source = MemSource::new();
        let left = numbers(&mut source, 1, (0..n as i64).map(Some));
        let right = numbers(&mut source, 2, (0..5 * LARGE).map(Some));
        read(source, &join(scan(&left), keyed(&right), JoinKind::Inner))
    };
    assert_eq!(of(2_048), (2_048, vec![1, 2], vec![(2, 2_048)]));
    assert_eq!(of(2_049), (2_049, vec![1, 2], vec![]));
    // Few rows for each key: looked at, then read whole.
    let mut source = MemSource::new();
    let left = numbers(&mut source, 1, (0..20).map(Some));
    let right = numbers(&mut source, 2, (0..150).map(Some));
    let got = read(source, &join(scan(&left), keyed(&right), JoinKind::Inner));
    assert_eq!(got, (20, vec![1, 2, 2], vec![]));
}

/// The rows that pass a filter are few, in many batches of few.
#[test]
fn rows_that_pass_a_filter_are_counted_together() {
    let passing = |t: &TableRef| PhysicalPlan::Filter {
        input: Box::new(scan(t)),
        predicate: Expr::col(1).binary(BinaryOp::Eq, Expr::lit(Datum::Int8(3))),
    };
    let mut source = MemSource::new();
    let left = numbers(&mut source, 1, (0..LARGE).map(Some));
    let right = numbers(&mut source, 2, (0..LARGE).map(Some));
    let got = read(
        source,
        &join(passing(&left), keyed(&right), JoinKind::Inner),
    );
    assert_eq!(got, (50, vec![1, 2], vec![(2, 50)]));
}

/// The keys reach a table through the joins, filters and columns above it.
#[test]
fn keys_go_down_to_the_table_they_are_of() {
    let mut source = MemSource::new();
    let large = numbers(&mut source, 1, (0..LARGE).map(Some));
    let other = numbers(&mut source, 2, (0..LARGE).map(Some));
    let few = numbers(&mut source, 3, [Some(12), Some(13)].into_iter());
    let both = join(keyed(&large), scan(&other), JoinKind::Inner);
    let turned = PhysicalPlan::Project {
        input: Box::new(PhysicalPlan::Filter {
            input: Box::new(both),
            predicate: Expr::col(1).binary(BinaryOp::Gt, Expr::lit(Datum::Int8(12))),
        }),
        exprs: vec![
            (Expr::col(0), "k".to_owned()),
            (Expr::col(3), "v".to_owned()),
        ],
    };
    let got = read(source, &join(turned, scan(&few), JoinKind::Inner));
    assert_eq!(got, (1, vec![3, 2], vec![(1, 2)]));
}

/// A projection that turns the columns round asks for the table's own column.
#[test]
fn keys_go_down_to_the_column_they_are_of() {
    let mut source = MemSource::new();
    let large = numbers(&mut source, 1, (0..LARGE).map(Some));
    let few = numbers(&mut source, 2, [Some(12), Some(13)].into_iter());
    let mut by_v = keyed(&large);
    if let PhysicalPlan::Keyed { index: i, .. } = &mut by_v {
        *i = index(2, vec![1], false);
    }
    let turned = PhysicalPlan::Project {
        input: Box::new(by_v),
        exprs: vec![
            (Expr::col(1), "v".to_owned()),
            (Expr::col(0), "k".to_owned()),
        ],
    };
    let got = read(source, &join(turned, scan(&few), JoinKind::Inner));
    assert_eq!(got, (100, vec![2], vec![(1, 2)]));
}

/// No row on the side read first: the other is not read.
#[test]
fn no_keys_read_nothing() {
    let mut source = MemSource::new();
    let none = numbers(&mut source, 1, [None].into_iter());
    let large = numbers(&mut source, 2, (0..LARGE).map(Some));
    let got = read(source, &join(keyed(&large), scan(&none), JoinKind::Inner));
    assert_eq!(got, (0, vec![1], vec![]));
    let mut source = MemSource::new();
    let none = numbers(&mut source, 1, [None].into_iter());
    let large = numbers(&mut source, 2, (0..LARGE).map(Some));
    let got = read(source, &join(scan(&none), keyed(&large), JoinKind::Left));
    assert_eq!(got, (1, vec![1], vec![]));
}

/// Keys of more bytes than are held for them.
#[test]
fn long_keys_are_not_looked_up() {
    for (len, probes) in [(20, vec![(2, 200)]), (6_000, vec![])] {
        let mut t = table(vec![
            Field::new("k", SqlType::TEXT, true),
            Field::new("v", SqlType::INT8, true),
        ]);
        let mut source = MemSource::new();
        let mut of = |id: u64, n: usize| {
            t.id = id;
            let key = |i| Datum::Text(format!("{i:0len$}").into());
            let rows: Vec<_> = (0..n).map(|i| vec![key(i), Datum::Null]).collect();
            source.insert(&t, &rows).unwrap();
            t.clone()
        };
        let (left, right) = (of(1, 200), of(2, 1_700));
        let got = read(source, &join(scan(&left), keyed(&right), JoinKind::Inner));
        assert_eq!(got, (200, vec![1, 2], probes), "{len}");
    }
}

/// `random()` is drawn for every row of its side, wanted or not.
#[test]
fn a_side_that_calls_a_volatile_function_finds_nothing_by_key() {
    let mut source = MemSource::new();
    let large = numbers(&mut source, 1, (0..9).map(Some));
    let draw = |of: Func| Expr::Func {
        func: of,
        args: vec![],
    };
    let random = Func::all().find(|f| f.is_volatile() && draw(*f).ty(&[]).is_ok());
    let random = draw(random.unwrap());
    let with = |e: &Expr| {
        let columns = vec![(Expr::col(0), "k".into()), (e.clone(), "x".into())];
        let test = Expr::Unary {
            op: UnaryOp::IsNotNull,
            arg: Box::new(e.clone()),
        };
        [
            PhysicalPlan::Project {
                input: Box::new(keyed(&large)),
                exprs: columns,
            },
            PhysicalPlan::Filter {
                input: Box::new(keyed(&large)),
                predicate: test,
            },
        ]
    };
    let finds = |p: &PhysicalPlan| {
        let op = build(p, &MemoryBudget::new(1 << 20)).unwrap();
        op.finds(&[Some(0)])
    };
    assert_eq!(with(&Expr::col(1)).each_ref().map(finds), [true, true]);
    assert_eq!(with(&random).each_ref().map(finds), [false, false]);
}

/// The rows of [`numbers`] with one `v`, by an index on it, which `by` finds by the join's keys.
fn pinned(t: &TableRef, v: Expr, by: IndexRef) -> PhysicalPlan {
    let end = Some(KeyBound {
        values: vec![v],
        inclusive: true,
    });
    PhysicalPlan::Keyed {
        one: by.unique,
        pins: 1,
        input: Box::new(PhysicalPlan::IndexScan {
            table: t.clone(),
            index: index(2, vec![1, 0], false),
            lo: end.clone(),
            hi: end,
            not_null: false,
            backward: false,
            ordered: false,
            projection: vec![0, 1],
            filter: None,
        }),
        index: by,
        only: false,
    }
}

fn index(id: u64, columns: Vec<usize>, unique: bool) -> IndexRef {
    IndexRef {
        id,
        name: String::new(),
        columns,
        unique,
    }
}

#[test]
fn keys_are_looked_up_among_the_rows_with_a_value() {
    // The index has the value before the key, or the key alone finds one row.
    let ways = [index(2, vec![1, 0], false), index(3, vec![0], true)];
    let seven = || Expr::lit(Datum::Int8(7));
    for by in ways {
        // Of these 107 alone has the value.
        let few = [Some(107), None, Some(4_000), Some(9_999)].into_iter();
        for (kind, rows) in [
            (JoinKind::Inner, 1),
            (JoinKind::Left, 4),
            (JoinKind::Semi, 1),
            (JoinKind::Anti, 3),
        ] {
            let mut source = MemSource::default();
            let small = numbers(&mut source, 1, few.clone());
            let large = numbers(&mut source, 2, (0..LARGE).map(Some));
            let got = read(
                source,
                &join(scan(&small), pinned(&large, seven(), by.clone()), kind),
            );
            assert_eq!(got, (rows, vec![1], vec![(2, 3)]), "{kind:?} {by:?}");
        }
        // 50 rows have the value: they are read, and not 100 keys looked up.
        let mut source = MemSource::default();
        let some = numbers(&mut source, 1, (0..100).map(|k| Some(7 + k * 10)));
        let large = numbers(&mut source, 2, (0..LARGE).map(Some));
        let plan = join(
            scan(&some),
            pinned(&large, seven(), by.clone()),
            JoinKind::Inner,
        );
        assert_eq!(read(source, &plan), (10, vec![1], vec![]), "{by:?}");
        // No row has a null value.
        let mut source = MemSource::default();
        let small = numbers(&mut source, 1, few);
        let large = numbers(&mut source, 2, (0..LARGE).map(Some));
        let null = Expr::null(SqlType::INT8);
        let plan = join(scan(&small), pinned(&large, null, by), JoinKind::Inner);
        assert_eq!(read(source, &plan), (0, vec![1], vec![]));
    }
}
