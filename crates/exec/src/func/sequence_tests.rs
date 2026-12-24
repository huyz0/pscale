use super::*;
use crate::ops::{Context, Operator, ValuesOp};
use crate::testgen::source::MemSource;
use crate::types::Field;

/// A sequence in a constant is asked once for all rows' numbers, one in a column once a row; none is
/// for a null.
#[test]
fn sequences_are_asked_of_the_host() {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let host = Fake {
        asked: Arc::clone(&asked),
        ..Fake::default()
    };
    let s = session_at(|| NOW).with_host(Box::new(host));
    let ty = |k| SqlType::of(k);
    let named = |id| Datum::Word(TypeKind::Regclass, id);
    let sequence = |id: Option<i64>| Expr::Literal {
        value: id.map_or(Datum::Null, named),
        ty: ty(TypeKind::Regclass),
    };
    let ids = [named(5), Datum::Null, named(6)];
    let ids = Column::from_datums(ty(TypeKind::Regclass), &ids).unwrap();
    let batch = Batch::new(vec![ids], 3);
    let fields = [Field {
        name: "s".into(),
        ty: ty(TypeKind::Regclass),
        nullable: true,
    }];
    let kinds = |args: &[Expr]| -> Vec<_> {
        let kind = |a: &Expr| a.ty(&fields).unwrap().kind;
        args.iter().map(kind).collect()
    };
    let run = |name, args: Vec<Expr>| {
        let e = call(name, &kinds(&args), args);
        let v = eval(&e, &batch, Sel::All(3), &env(&s)).unwrap();
        let c = v.into_column(3, Sel::All(3), &env(&s)).unwrap();
        let all: Vec<_> = (0..3).map(|i| c.datum(i)).collect();
        (all, std::mem::take(&mut *asked.lock().unwrap()).join(", "))
    };
    let each = || Expr::col(0);
    let ints = |v: [i64; 3]| v.map(Datum::Int8).to_vec();
    let nulls = |[a, b, c]: [Option<i64>; 3]| {
        [a, b, c]
            .map(|v| v.map_or(Datum::Null, Datum::Int8))
            .to_vec()
    };
    let one = sequence(Some(9));
    assert_eq!(
        run("nextval", vec![one.clone()]),
        (ints([1, 2, 3]), "next 9 3".into())
    );
    let (got, calls) = run("nextval", vec![each()]);
    assert_eq!(
        (got, &*calls),
        (nulls([Some(4), None, Some(5)]), "next 5 1, next 6 1")
    );
    let (got, calls) = run("nextval", vec![sequence(None)]);
    assert_eq!((got, &*calls), (nulls([None; 3]), ""));
    let (got, calls) = run("currval", vec![each()]);
    assert_eq!(
        (got, &*calls),
        (
            nulls([Some(5), None, Some(6)]),
            "last Some(5), last Some(6)"
        )
    );
    assert_eq!(run("lastval", vec![]).0, ints([-1; 3]));
    let seven = Expr::lit(Datum::Int8(7));
    let (got, calls) = run("setval", vec![each(), seven.clone()]);
    assert_eq!(
        (got, &*calls),
        (
            nulls([Some(7), None, Some(7)]),
            "set 5 7 true, set 6 7 true"
        )
    );
    let no = Expr::lit(Datum::Bool(false));
    let (got, calls) = run("setval", vec![one.clone(), seven, no]);
    assert_eq!(
        (got, &*calls),
        (ints([7; 3]), "set 9 7 false, set 9 7 false, set 9 7 false")
    );

    // A row at a time, the same.
    let row =
        |name, args: Vec<Expr>| eval_row(&call(name, &kinds(&args), args), &[], &env(&s)).unwrap();
    assert_eq!(row("nextval", vec![one.clone()]), Datum::Int8(6));
    assert_eq!(row("currval", vec![one.clone()]), Datum::Int8(9));
    assert_eq!(row("lastval", vec![]), Datum::Int8(-1));
    let three = Expr::lit(Datum::Int8(3));
    assert_eq!(
        row("setval", vec![one.clone(), three.clone()]),
        Datum::Int8(3)
    );
    let yes = Expr::lit(Datum::Bool(true));
    assert_eq!(row("setval", vec![one.clone(), three, yes]), Datum::Int8(3));
    assert_eq!(asked.lock().unwrap()[3..], ["set 9 3 true", "set 9 3 true"]);

    // What it is, as `SELECT` reads it.
    let of = |name, id| row(name, vec![sequence(id)]);
    assert_eq!(of("pscale_last_value", Some(7)), Datum::Int8(70));
    assert_eq!(of("pscale_log_cnt", Some(7)), Datum::Int8(3));
    assert_eq!(of("pscale_is_called", Some(7)), Datum::Bool(false));
    assert_eq!(of("pg_sequence_last_value", Some(7)), Datum::Null);
    assert_eq!(of("pg_sequence_last_value", Some(8)), Datum::Int8(80));
    assert_eq!(of("pg_sequence_last_value", None), Datum::Null);
    let text = |v: &str| Expr::lit(Datum::Text(v.into()));
    let serial = |column| row("pg_get_serial_sequence", vec![text("t"), text(column)]);
    assert_eq!(serial("c"), Datum::Text("t.c".into()));
    assert_eq!(serial("plain"), Datum::Null);
}

/// `INSERT .. VALUES` asks once for the numbers of all rows, where no row can tell.
#[test]
fn values_take_the_numbers_of_all_rows_at_once() {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let host = Fake {
        asked: Arc::clone(&asked),
        ..Fake::default()
    };
    let s = session_at(|| NOW).with_host(Box::new(host));
    let of = |name, id| {
        let id = Expr::Literal {
            value: Datum::Word(TypeKind::Regclass, id),
            ty: SqlType::of(TypeKind::Regclass),
        };
        call(name, &[TypeKind::Regclass], vec![id])
    };
    let next = |id| of("nextval", id);
    let int = |i| Expr::lit(Datum::Int8(i));
    let field = |name: &str| Field {
        name: name.into(),
        ty: SqlType::of(TypeKind::Int8),
        nullable: true,
    };
    let source = MemSource::new();
    let cx = Context {
        env: env(&s),
        source: &source,
        interrupt: None,
    };
    let run = |rows: Vec<Vec<Expr>>, all: bool| {
        let schema = vec![field("a"), field("b")];
        let mut op = ValuesOp::new(schema, rows);
        if all {
            op.all();
        }
        let (mut out, mut got) = (Batch::empty(), Vec::new());
        while op.next(&cx, &mut out).unwrap() {
            for i in 0..out.len {
                let [a, b] = [0, 1].map(|c| match out.columns[c].datum(i) {
                    Datum::Int8(v) => v,
                    other => panic!("{other:?}"),
                });
                got.push((a, b));
            }
        }
        (got, std::mem::take(&mut *asked.lock().unwrap()).join(", "))
    };
    let plain = |i| vec![next(1), int(i)];
    assert_eq!(
        run(vec![plain(7), plain(8), plain(9)], true),
        (vec![(1, 7), (2, 8), (3, 9)], "next 1 3".into())
    );
    // A reader may stop after any row.
    let two = || vec![plain(7), plain(8)];
    assert_eq!(
        run(two(), false),
        (vec![(4, 7), (5, 8)], "next 1 1, next 1 1".into())
    );
    assert_eq!(run(vec![plain(7)], true), (vec![(6, 7)], "next 1 1".into()));
    // Each of another sequence.
    let both = || vec![next(1), next(2)];
    assert_eq!(run(vec![both(), both()], true).1, "next 1 2, next 2 2");
    // One sequence for both columns, or not in each row, or another one there.
    let twice = || vec![next(1), next(1)];
    let calls = run(vec![twice(), twice()], true).1;
    assert_eq!(calls, ["next 1 1"; 4].join(", "));
    let calls = run(vec![plain(7), vec![int(5), int(8)], plain(9)], true).1;
    assert_eq!(calls, "next 1 1, next 1 1");
    let calls = run(vec![vec![int(5), int(8)], plain(9)], true).1;
    assert_eq!(calls, "next 1 1");
    let calls = run(vec![plain(7), vec![next(2), int(8)]], true).1;
    assert_eq!(calls, "next 1 1, next 2 1");
    let calls = run(vec![plain(7), vec![next(1), next(1)]], true).1;
    assert_eq!(calls, ["next 1 1"; 3].join(", "));
    // `currval` sees each.
    let seen = || vec![next(1), of("currval", 1)];
    let calls = run(vec![seen(), seen()], true).1;
    assert_eq!(calls, ["next 1 1, last Some(1)"; 2].join(", "));
}
