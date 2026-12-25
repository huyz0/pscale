//! What an index is asked of the columns that it has beside its words or vectors.

use std::sync::Mutex;

use super::ops::table;
use crate::error::Result;
use crate::expr::{BinaryOp, Expr};
use crate::memory::MemoryBudget;
use crate::ops::{
    Context, KeyEnd, Matched, Near, RowCursor, Sought, TableSource, build, collect, reads,
};
use crate::plan::{
    Beside, IndexRef, KeyPart, Match, Measure, NearRef, PhysicalPlan, SortKey, TableRef, Test,
    WordsRef,
};
use crate::scalar::eval::{Env, eval_row};
use crate::testgen::source::MemSource;
use crate::types::{Datum, Field, SqlType, TypeKind};

type Known = Vec<Beside<Vec<Datum>>>;

/// A table whose indexes find nothing and keep what they are asked, and which columns are to be read.
#[derive(Default)]
struct Asked(MemSource, Mutex<Vec<Known>>, Mutex<Vec<Option<Vec<bool>>>>);

impl TableSource for Asked {
    fn scan(&self, table: &TableRef) -> Result<Box<dyn RowCursor + Send>> {
        self.0.scan(table)
    }

    fn get(&self, table: &TableRef, key: &[Datum], row: &mut Vec<u8>) -> Result<bool> {
        self.0.get(table, key, row)
    }

    fn range(
        &self,
        table: &TableRef,
        index: &IndexRef,
        lo: Option<KeyEnd<'_>>,
        hi: Option<KeyEnd<'_>>,
    ) -> Result<Box<dyn RowCursor + Send>> {
        self.0.range(table, index, lo, hi)
    }

    fn nearest(
        &self,
        _: &TableRef,
        _: &NearRef,
        (_, beside): (&Datum, &[Beside<Vec<Datum>>]),
        _: usize,
    ) -> Result<Option<Near>> {
        self.1.lock().unwrap().push(beside.to_vec());
        Ok(None)
    }

    fn matching(
        &self,
        _: &TableRef,
        any: &[Sought<'_>],
        wanted: Option<&[bool]>,
    ) -> Result<Option<Matched>> {
        self.2.lock().unwrap().push(wanted.map(<[bool]>::to_vec));
        let of = any.iter().map(|s| s.beside.clone());
        self.1.lock().unwrap().extend(of);
        Ok(None)
    }
}

fn int(i: i64) -> Expr {
    Expr::lit(Datum::Int8(i))
}

fn is(op: BinaryOp, part: KeyPart) -> Beside {
    let test = Test::Is(op, part);
    Beside { column: 0, test }
}

fn wrong() -> Beside {
    is(
        BinaryOp::Eq,
        KeyPart::One(int(1).binary(BinaryOp::Div, int(0))),
    )
}

/// What is asked by a sort by nearness and by a search for words that both have `beside`.
fn asked(beside: &[Beside]) -> Vec<Known> {
    asked_of(beside, None).0
}

/// The same, and what is to be read of rows that are found exactly, for which there is the plan `exact`.
fn asked_of(
    beside: &[Beside],
    exact: Option<PhysicalPlan>,
) -> (Vec<Known>, Vec<Option<Vec<bool>>>) {
    let t = table(vec![Field::new("k", SqlType::INT8, true)]);
    let mut source = Asked(MemSource::new(), Mutex::default(), Mutex::default());
    source.0.insert(&t, &[vec![Datum::Int8(1)]]).unwrap();
    let budget = MemoryBudget::new(1 << 24);
    let cx = Context {
        env: Env::default(),
        source: &source,
        interrupt: None,
    };
    for plan in plans(beside, exact) {
        let limited = PhysicalPlan::Limit {
            input: Box::new(plan),
            limit: Some(int(1)),
            offset: None,
        };
        let mut op = build(&limited, &budget).unwrap();
        let rows = collect(op.as_mut(), &cx).unwrap();
        assert_eq!(rows, [[Datum::Int8(1)]]);
    }
    let (_, known, wanted) = (source.0, source.1, source.2);
    (known.into_inner().unwrap(), wanted.into_inner().unwrap())
}

/// A sort by nearness and a search for words that both have `beside`.
fn plans(beside: &[Beside], exact: Option<PhysicalPlan>) -> [PhysicalPlan; 2] {
    let scan = PhysicalPlan::SeqScan {
        table: table(vec![Field::new("k", SqlType::INT8, true)]),
        projection: vec![0],
        filter: None,
    };
    let near = PhysicalPlan::Nearest {
        input: Box::new(PhysicalPlan::Sort {
            input: Box::new(scan.clone()),
            keys: vec![SortKey {
                expr: Expr::col(0),
                descending: false,
                nulls_first: false,
            }],
        }),
        path: None,
        index: NearRef {
            id: 9,
            name: "near".into(),
            column: 0,
            included: vec![0],
            measure: Measure::L2,
        },
        query: int(3),
        beside: beside.to_vec(),
        rest: None,
        below: None,
    };
    let words = PhysicalPlan::Matching {
        input: Box::new(scan),
        path: None,
        exact: exact.map(Box::new),
        bounded: false,
        any: vec![Match {
            index: WordsRef {
                id: 8,
                name: "words".into(),
                column: 0,
                included: vec![0],
                config: None,
            },
            queries: vec![Expr::Cast {
                arg: Box::new(Expr::lit(Datum::Text("cat".into()))),
                to: SqlType::of(TypeKind::Tsquery),
            }],
            beside: beside.to_vec(),
        }],
    };
    [near, words]
}

#[test]
fn the_values_are_known_when_the_index_is_asked() {
    let list = |all: &[Option<i64>]| {
        let of = |v: &Option<i64>| v.map_or(Expr::null(SqlType::INT8), int);
        KeyPart::List(all.iter().map(of).collect())
    };
    let sum = int(2).binary(BinaryOp::Add, int(3));
    let beside = [
        is(BinaryOp::Lt, KeyPart::One(sum)),
        is(BinaryOp::Eq, list(&[Some(4), None, Some(6)])),
        is(BinaryOp::Eq, list(&[None])),
        Beside {
            column: 0,
            test: Test::IsNull,
        },
        Beside {
            column: 0,
            test: Test::IsNotNull,
        },
    ];
    let known = |test| Beside { column: 0, test };
    let want = vec![
        known(Test::Is(BinaryOp::Lt, vec![Datum::Int8(5)])),
        known(Test::Is(BinaryOp::Eq, vec![Datum::Int8(4), Datum::Int8(6)])),
        known(Test::Is(BinaryOp::Eq, Vec::new())),
        known(Test::IsNull),
        known(Test::IsNotNull),
    ];
    assert_eq!(asked(&beside), [want.clone(), want]);
}

/// The columns of the scan that is made if the rows are found exactly, and of its filter.
#[test]
fn the_index_is_told_what_is_read_of_rows_it_finds_exactly() {
    let scan = |projection: Vec<usize>, tests: &[usize]| {
        let field = |name| Field::new(name, SqlType::INT8, true);
        let test = |c: &usize| Expr::col(*c).binary(BinaryOp::Gt, int(0));
        PhysicalPlan::SeqScan {
            table: table(["k", "a", "b", "c"].map(field).into()),
            projection,
            filter: (!tests.is_empty()).then(|| Expr::And(tests.iter().map(test).collect())),
        }
    };
    let limited = |input| PhysicalPlan::Limit {
        input: Box::new(input),
        limit: None,
        offset: None,
    };
    for (exact, want) in [
        (scan(vec![2, 0], &[]), [true, false, true, false]),
        (limited(scan(vec![0], &[3, 0])), [true, false, false, true]),
        (limited(limited(scan(vec![], &[]))), [false; 4]),
    ] {
        assert_eq!(reads(&exact), Some(want.to_vec()));
        assert_eq!(asked_of(&[], Some(exact)).1, [Some(want.to_vec())]);
    }
    assert_eq!(asked_of(&[], None).1, [None]);
}

/// A value that cannot be made is an error only for a row that is compared with it: a search by nearness is
/// asked without the condition, and one for words, whose rows nobody would test, not at all.
#[test]
fn a_value_that_cannot_be_made_is_not_asked() {
    let five = is(BinaryOp::Gt, KeyPart::One(int(5)));
    let known = five.known(&Env::default()).unwrap();
    assert_eq!(asked(&[wrong(), five]), [vec![known]]);
}

/// The condition that a row is tested by again, if it changed since the index was read, is the one asked.
#[test]
fn a_condition_tests_a_row_as_it_says() {
    let t = table(vec![Field::new("k", SqlType::INT8, true)]);
    let holds = |of: &Beside, k: Datum| {
        let test = of.test(&t);
        eval_row(&test, &[k], &Env::default()).unwrap() == Datum::Bool(true)
    };
    let eight = |op| is(op, KeyPart::One(int(8)));
    let null = |test| Beside { column: 0, test };
    for (of, want) in [
        (eight(BinaryOp::Eq), [false, true, false, false]),
        (eight(BinaryOp::Lt), [true, false, false, false]),
        (eight(BinaryOp::Le), [true, true, false, false]),
        (eight(BinaryOp::Gt), [false, false, true, false]),
        (eight(BinaryOp::Ge), [false, true, true, false]),
        (
            is(BinaryOp::Eq, KeyPart::List(vec![int(7), int(9)])),
            [true, false, true, false],
        ),
        (null(Test::IsNull), [false, false, false, true]),
        (null(Test::IsNotNull), [true, true, true, false]),
    ] {
        let keys = [7, 8, 9].map(Datum::Int8).into_iter().chain([Datum::Null]);
        let got: Vec<_> = keys.map(|k| holds(&of, k)).collect();
        assert_eq!(got, want, "{of:?}");
    }
    // One value as an index is asked for it: an `inet` is compared with a `cidr` as such.
    let t = table(vec![Field::new("net", SqlType::of(TypeKind::Cidr), true)]);
    let net = KeyPart::One(Expr::null(SqlType::of(TypeKind::Inet)));
    assert_eq!(is(BinaryOp::Eq, net.clone()).test(&t), net.test(&t, 0));
    assert_ne!(net.test(&t, 0), is(BinaryOp::Lt, net).test(&t));
}

/// What reads a plan's expressions sees the values, and they have the types of their columns.
#[test]
fn the_values_are_a_part_of_the_plan() {
    let two = KeyPart::List(vec![int(41), int(42)]);
    let given = [
        is(BinaryOp::Lt, KeyPart::One(int(40))),
        is(BinaryOp::Eq, two),
    ];
    let null = Beside {
        column: 0,
        test: Test::IsNull,
    };
    for plan in plans(&[&given[..], std::slice::from_ref(&null)].concat(), None) {
        let exprs = plan.exprs();
        let has = [40, 41, 42].map(|i| exprs.contains(&&int(i)));
        assert_eq!(has, [true; 3], "{plan:?}");
        assert!(plan.schema().is_ok());
    }
    let text = Expr::lit(Datum::Text("x".into()));
    let far = Beside { column: 1, ..null };
    for wrong in [is(BinaryOp::Eq, KeyPart::One(text)), far] {
        for plan in plans(std::slice::from_ref(&wrong), None) {
            assert!(plan.schema().is_err(), "{plan:?}");
        }
    }
}
