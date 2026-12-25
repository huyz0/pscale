//! Subqueries that read the row around them, as values and as the right side of a join.

use super::common::{
    MANY, Pairs, append, common, count, fields, filter, int, join, limit, many, numbers, plus_one,
    project, recursion, values,
};
use super::run;
use crate::batch::Batch;
use crate::error::SqlState;
use crate::expr::{BinaryOp, Expr};
use crate::plan::{Gives, InitValue, Known, PhysicalPlan as P, Subplan};
use crate::types::{Datum, Field, SqlType};

/// Init value 0, which the subquery of [`each`] reads.
fn outer() -> Expr {
    Expr::InitRef {
        index: 0,
        ty: SqlType::INT8,
    }
}

/// `plan`, which reads [`outer`], as init value 1.
fn each(plan: P, gives: Gives) -> Vec<InitValue> {
    each_of(vec![], plan, gives)
}

/// [`each`] with init values `own` of the subquery's before it.
fn each_of(own: Vec<InitValue>, plan: P, gives: Gives) -> Vec<InitValue> {
    let mut init = vec![InitValue::Outer(SqlType::INT8)];
    init.extend(own);
    init.push(InitValue::Subplan(Box::new(Subplan {
        first: 0,
        outer: 1,
        plan,
        gives,
        known: None,
    })));
    init
}

/// Init value `index` for `arg`.
fn asked(index: usize, arg: Expr, ty: SqlType) -> Expr {
    Expr::Subplan {
        index,
        args: vec![(arg, SqlType::INT8)],
        ty,
    }
}

fn lateral(input: P, outer: bool) -> P {
    P::Lateral {
        input: Box::new(input),
        index: 1,
        args: vec![(Expr::col(0), SqlType::INT8)],
        outer,
        schema: fields(1),
    }
}

fn is(l: Expr, op: BinaryOp, r: Expr) -> Expr {
    l.binary(op, r)
}

const NULL: Datum = Datum::Null;

fn one(rows: Vec<Vec<Datum>>) -> Vec<Datum> {
    rows.into_iter().map(|mut r| r.remove(0)).collect()
}

fn ints(all: &[i64]) -> Vec<Datum> {
    all.iter().map(|v| Datum::Int8(*v)).collect()
}

/// The first columns of `src`'s rows whose second is the row's value.
fn children(src: &Pairs) -> P {
    let of = filter(src.scan(), is(Expr::col(1), BinaryOp::Eq, outer()));
    project(of, vec![Expr::col(0)])
}

#[test]
fn a_value_is_that_of_its_row() {
    let src = many();
    let by = |init, rows: &[i64], ty| {
        let root = project(values(rows), vec![asked(1, Expr::col(0), ty)]);
        src.run(init, root).map(one)
    };
    let ten = |rows| by(each(count(children(&src)), Gives::One), rows, SqlType::INT8);
    assert_eq!(ten(&[3, 999, 1_000, -1]).unwrap(), ints(&[10, 10, 0, 0]));
    // No row is a null, and several are an error.
    let first = filter(
        children(&src),
        is(
            Expr::col(0),
            BinaryOp::Eq,
            is(outer(), BinaryOp::Mul, int(10)),
        ),
    );
    let got = by(each(first, Gives::One), &[7, 1_000], SqlType::INT8).unwrap();
    assert_eq!(got, [Datum::Int8(70), NULL]);
    let e = by(each(children(&src), Gives::One), &[7], SqlType::INT8).unwrap_err();
    assert_eq!(e.state, SqlState::CardinalityViolation);
    // It ends at the first row, before what fails.
    let broken = append(
        vec![
            children(&src),
            project(values(&[0]), vec![is(int(1), BinaryOp::Div, Expr::col(0))]),
        ],
        1,
    );
    let there = |rows| by(each(broken.clone(), Gives::Exists), rows, SqlType::BOOL);
    assert_eq!(there(&[7]).unwrap(), [Datum::Bool(true)]);
    let e = there(&[7, 1_000]).unwrap_err();
    assert_eq!(e.state, SqlState::DivisionByZero);
}

#[test]
fn any_is_null_if_no_row_holds_and_one_is_unknown() {
    let src = many();
    // Whether the row's value is less than 2, 4 or, unless it is over 5, a null.
    let null = Expr::Literal {
        value: NULL,
        ty: SqlType::INT8,
    };
    let known = P::Values {
        schema: fields(1),
        rows: vec![vec![int(2)], vec![int(4)]],
    };
    let unknown = P::Values {
        schema: fields(1),
        rows: vec![vec![null]],
    };
    let rows = append(
        vec![known, filter(unknown, is(outer(), BinaryOp::Le, int(5)))],
        1,
    );
    let test = project(rows, vec![is(outer(), BinaryOp::Lt, Expr::col(0))]);
    let root = project(
        values(&[1, 3, 4, 5, 6]),
        vec![asked(1, Expr::col(0), SqlType::BOOL)],
    );
    let got = one(src.run(each(test, Gives::Any), root).unwrap());
    let (yes, no) = (Datum::Bool(true), Datum::Bool(false));
    assert_eq!(got, [yes.clone(), yes, NULL, NULL, no]);
}

#[test]
fn an_answer_is_given_again_for_the_same_values() {
    let src = many();
    let rows: Vec<i64> = (0..600).map(|i| i % 3).collect();
    let root = project(values(&rows), vec![asked(1, Expr::col(0), SqlType::INT8)]);
    let init = each(count(children(&src)), Gives::One);
    let got = numbers(&src.run(init, root).unwrap());
    assert_eq!(got, vec![10; 600]);
    assert_eq!(src.scans.get(), 3);
}

#[test]
fn what_reads_no_outer_value_is_computed_once() {
    let src = many();
    // A hash table of all rows, which the row's value is looked up in.
    let of = project(join(values(&[0]), src.scan(), 0, 1), vec![Expr::col(1)]);
    let of = filter(of, is(Expr::col(0), BinaryOp::Lt, outer()));
    let root = project(
        values(&(0..20).collect::<Vec<_>>()),
        vec![asked(1, Expr::col(0), SqlType::INT8)],
    );
    let got = numbers(&src.run(each(count(of), Gives::One), root).unwrap());
    assert_eq!(got, (0..20).map(|v| v.min(10)).collect::<Vec<i64>>());
    assert_eq!(src.scans.get(), 1);
}

#[test]
fn its_own_init_values_are_computed_anew() {
    let src = many();
    // The row's value and the next, twice, less a number that is the same for all rows.
    let next = is(outer(), BinaryOp::Add, int(1));
    let own = vec![
        InitValue::Rows(Box::new(project(values(&[0]), vec![next]))),
        InitValue::Subquery(Box::new(limit(common(1, 1), 1))),
        InitValue::Subquery(Box::new(count(src.scan()))),
    ];
    let of = |index| Expr::InitRef {
        index,
        ty: SqlType::INT8,
    };
    let sum = is(Expr::col(0), BinaryOp::Add, of(2));
    let sum = is(is(sum, BinaryOp::Add, outer()), BinaryOp::Sub, of(3));
    let init = each_of(own, project(common(1, 1), vec![sum]), Gives::One);
    let root = project(
        values(&[1, 50, 7]),
        vec![asked(4, Expr::col(0), SqlType::INT8)],
    );
    let got = numbers(&src.run(init, root).unwrap());
    assert_eq!(got, [5 - MANY, 152 - MANY, 23 - MANY]);
    assert_eq!(src.scans.get(), 1);
}

#[test]
fn a_recursion_in_it_begins_anew() {
    let src = many();
    // From the row's value up to 5.
    let start = project(values(&[0]), vec![outer()]);
    let less = is(Expr::col(0), BinaryOp::Lt, int(5));
    let step = project(filter(common(1, 1), less), vec![plus_one()]);
    let mut own = recursion(start, step, false, 1);
    let InitValue::Recursion(r) = &mut own[1] else {
        unreachable!()
    };
    r.work = 1;
    let init = each_of(own, count(common(2, 1)), Gives::One);
    let root = project(
        values(&[1, 5, 3, 9]),
        vec![asked(3, Expr::col(0), SqlType::INT8)],
    );
    assert_eq!(numbers(&src.run(init, root).unwrap()), [5, 1, 3, 1]);
}

#[test]
fn a_member_is_found_among_all_values() {
    let src = many();
    let schema = vec![Field::new("x", SqlType::INT8, true)];
    let of = |all: &[Datum]| P::Values {
        schema: schema.clone(),
        rows: all.iter().map(|d| vec![lit(d)]).collect(),
    };
    fn lit(d: &Datum) -> Expr {
        Expr::Literal {
            value: d.clone(),
            ty: SqlType::INT8,
        }
    }
    let ask = [Datum::Int8(1), Datum::Int8(2), NULL];
    let look = |all: &[Datum]| {
        let root = project(of(&ask), vec![asked(0, Expr::col(0), SqlType::BOOL)]);
        let init = vec![InitValue::Set(Box::new(of(all)))];
        one(src.run(init, root).unwrap())
    };
    let (yes, no) = (Datum::Bool(true), Datum::Bool(false));
    assert_eq!(look(&[]), [no.clone(), no.clone(), no.clone()]);
    assert_eq!(look(&ints(&[2, 3])), [no, yes.clone(), NULL]);
    assert_eq!(look(&[Datum::Int8(2), NULL]), [NULL, yes, NULL]);
}

#[test]
fn what_runs_often_is_looked_up_among_values() {
    let src = many();
    // Whether the row's value is a second column of a row, by its last argument.
    let look = |after, second: P, rows: &[i64]| {
        let mut init = vec![
            InitValue::Set(Box::new(second)),
            InitValue::Outer(SqlType::INT8),
            InitValue::Outer(SqlType::INT8),
        ];
        let of = Expr::InitRef {
            index: 1,
            ty: SqlType::INT8,
        };
        let plan = filter(src.scan(), is(Expr::col(1), BinaryOp::Eq, of));
        init.push(InitValue::Subplan(Box::new(Subplan {
            first: 1,
            outer: 2,
            plan,
            gives: Gives::Exists,
            known: Some(Known { set: 0, after }),
        })));
        let ask = Expr::Subplan {
            index: 3,
            args: vec![(Expr::col(0), SqlType::INT8); 2],
            ty: SqlType::BOOL,
        };
        src.scans.set(0);
        let got = one(src.run(init, project(values(rows), vec![ask])).unwrap());
        let want = |v: &i64| Datum::Bool(*v < MANY / 10);
        assert_eq!(got, rows.iter().map(want).collect::<Vec<_>>());
        src.scans.get()
    };
    let second = || project(src.scan(), vec![Expr::col(1)]);
    let rows: Vec<i64> = (990..1_010).collect();
    assert_eq!(look(5, second(), &rows), 5 + 1);
    assert_eq!(look(0, second(), &rows), 1);
    assert_eq!(look(100, second(), &rows), 20);
    assert_eq!(look(5, second(), &[7; 20]), 1, "it ran once");
    // Values that cannot be had are not asked for again.
    let broken = project(src.scan(), vec![is(int(1), BinaryOp::Div, Expr::col(0))]);
    assert_eq!(look(5, broken, &rows), 20 + 1);
}

#[test]
fn a_join_runs_its_right_side_for_each_row() {
    let src = many();
    let ours = |outer, rows: &[i64]| {
        let init = each(children(&src), Gives::Rows);
        src.run(init, lateral(values(rows), outer)).unwrap()
    };
    let got = ours(false, &[2, 1_000, 0]);
    let left: Vec<i64> = [2; 10].into_iter().chain([0; 10]).collect();
    assert_eq!(numbers(&got), left);
    let right: Vec<Datum> = got.into_iter().map(|mut r| r.remove(1)).collect();
    assert_eq!(right, ints(&(20..30).chain(0..10).collect::<Vec<_>>()));
    // A row without any stands beside nulls.
    let got = ours(true, &[1_000, 999, 1_001]);
    assert_eq!(got.len(), 12);
    assert_eq!(got[0], [Datum::Int8(1_000), NULL]);
    assert_eq!(got[1], ints(&[999, 9_990]));
    assert_eq!(got[11], [Datum::Int8(1_001), NULL]);
    // More rows than go in a batch, for each of two.
    let init = each(project(src.scan(), vec![outer()]), Gives::Rows);
    let got = src
        .run(init, count(lateral(values(&[1, 2]), false)))
        .unwrap();
    assert_eq!(numbers(&got), [2 * MANY]);
}

#[test]
fn a_join_ends_with_its_reader() {
    let src = many();
    // The second row's fails.
    let by = is(int(6), BinaryOp::Div, outer());
    let init = || each(project(values(&[0]), vec![by.clone()]), Gives::Rows);
    let root = lateral(values(&[2, 0]), false);
    let got = src
        .run(init(), limit(root.clone(), 1))
        .map(|r| r[0].clone());
    assert_eq!(got.unwrap(), ints(&[2, 3]));
    let e = src.run(init(), root).unwrap_err();
    assert_eq!(e.state, SqlState::DivisionByZero);
}

#[test]
fn answers_and_members_are_within_the_budget() {
    let src = many();
    // The answers go when there is no room for them; the members cannot.
    let of = project(values(&[0]), vec![outer()]);
    let first = || project(src.scan(), vec![Expr::col(0)]);
    let root = project(first(), vec![asked(1, Expr::col(0), SqlType::INT8)]);
    let got = src.within(1 << 14, each(of, Gives::One), limit(root, 900));
    assert_eq!(numbers(&got.unwrap()), (0..900).collect::<Vec<_>>());
    let root = project(values(&[1]), vec![asked(0, Expr::col(0), SqlType::BOOL)]);
    let e = src.within(1 << 14, vec![InitValue::Set(Box::new(first()))], root);
    assert_eq!(e.unwrap_err().state, SqlState::OutOfMemory);
}

#[test]
fn wrong_subqueries_are_refused_before_any_row_is_read() {
    let src = many();
    let refused = |init, root| {
        let e = src.run(init, root).unwrap_err();
        assert_eq!(e.state, SqlState::DatatypeMismatch, "{e:?}");
        assert_eq!(src.scans.get(), 0);
    };
    let ask = |ty| project(values(&[1]), vec![asked(1, Expr::col(0), ty)]);
    // Two columns, no bool, a wrong type, one too many values, none of that kind.
    refused(each(src.scan(), Gives::One), ask(SqlType::INT8));
    refused(each(children(&src), Gives::Any), ask(SqlType::BOOL));
    refused(each(children(&src), Gives::One), ask(SqlType::TEXT));
    let mut two = each(children(&src), Gives::One);
    let InitValue::Subplan(s) = &mut two[1] else {
        unreachable!()
    };
    s.outer = 2;
    refused(two, ask(SqlType::INT8));
    refused(vec![InitValue::Expr(int(1)); 2], ask(SqlType::INT8));
    refused(each(src.scan(), Gives::Rows), lateral(values(&[1]), false));
}

#[test]
fn a_long_row_beside_many_goes_up_in_pieces() {
    const LONG: usize = 100_000;
    let field = |name: &str, ty| Field::new(name, ty, true);
    let root = P::Lateral {
        input: Box::new(P::Values {
            schema: vec![field("n", SqlType::INT8), field("t", SqlType::TEXT)],
            rows: vec![vec![
                Expr::lit(Datum::Int8(1)),
                Expr::lit(Datum::Text("x".repeat(LONG).into())),
            ]],
        }),
        index: 1,
        args: vec![(Expr::col(0), SqlType::INT8)],
        outer: false,
        schema: vec![field("a", SqlType::INT8)],
    };
    let (mut run, _) = run::run(each(run::scan(None), Gives::Rows), root, &[]);
    let (mut b, mut seen) = (Batch::empty(), 0);
    while run.next(&mut b).unwrap() {
        assert!(b.rows() * LONG <= (1 << 20) + LONG, "{} rows", b.rows());
        (0..b.rows()).for_each(|i| {
            assert_eq!(b.row(i)[2], Datum::Int8(seen));
            seen += 1;
        });
        if seen >= 100 {
            return;
        }
    }
    panic!("only {seen} rows");
}
