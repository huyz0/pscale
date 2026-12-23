//! `parse_ident` against recorded answers of Postgres 17.

mod common;

use common::recorded;
use pscale_exec::arrays::{ArrayFunc, ArrayOp};
use pscale_exec::expr::Expr;
use pscale_exec::scalar::eval::{Env, eval_row};
use pscale_exec::testgen::Rng;
use pscale_exec::types::{Datum, SqlType, TypeKind};

#[test]
fn names_are_taken_apart_as_in_postgres() {
    let ty = SqlType::of(TypeKind::Text.array().expect("text has arrays"));
    let func = ArrayFunc::all().find(|f| f.name() == "parse_ident");
    let func = func.expect("in the table");
    let mut out = Vec::new();
    let mut call = |name: Option<&str>, strict: Expr| {
        let name = match name {
            Some(name) => Expr::lit(Datum::Text(name.into())),
            None => Expr::null(SqlType::TEXT),
        };
        out.push(Expr::Array {
            op: ArrayOp::Call(func),
            args: vec![name, strict],
            ty,
        });
    };
    let known = [
        "",
        " ",
        "a",
        "Schemax.Tabley",
        "\"SchemaX\".\"TableY\"",
        "foo.boo[]",
        " first . \"  second  \" .\"   third   \".  \"  \"  . \"x\"\"y\"\"\"",
        "\"a\"b",
        "\"\"",
        "\"\"\"\"",
        "\"a",
        "\"a\"\"",
        "a..b",
        ".a",
        "a.",
        "a. ",
        "1020",
        "10.b",
        "a.1",
        "_x$1.É9",
        "a b",
        "a.b;c",
        "日本.語",
        "xxx.\"É\"",
    ];
    for name in known {
        for strict in [true, false] {
            call(Some(name), Expr::lit(Datum::Bool(strict)));
        }
    }
    call(None, Expr::lit(Datum::Bool(true)));
    call(Some("a"), Expr::null(SqlType::BOOL));
    let mut rng = Rng::new(3);
    let pieces = [
        "a", "B", "\"", "\"", ".", ".", " ", "1", "$", "_", "É", "\t", "\u{b}", "-", "\"\"",
    ];
    for _ in 0..600 {
        let name: String = (0..1 + rng.below(9)).map(|_| rng.pick(&pieces)).collect();
        call(Some(&name), Expr::lit(Datum::Bool(rng.chance(2))));
    }
    recorded::check("names", &out);
}

#[test]
fn a_refused_name_says_where() {
    let func = ArrayFunc::all().find(|f| f.name() == "parse_ident");
    let func = func.expect("in the table");
    for (name, detail) in [
        ("a..b", Some("No valid identifier before \".\".")),
        (".a", Some("No valid identifier before \".\".")),
        ("a.", Some("No valid identifier after \".\".")),
        ("a. 1", Some("No valid identifier after \".\".")),
        ("1", None),
        ("a b", None),
        ("\"a", Some("String has unclosed double quotes.")),
        ("\"\"", Some("Quoted identifier must not be empty.")),
    ] {
        let e = Expr::Array {
            op: ArrayOp::Call(func),
            args: vec![
                Expr::lit(Datum::Text(name.into())),
                Expr::lit(Datum::Bool(true)),
            ],
            ty: SqlType::of(TypeKind::Text.array().expect("text has arrays")),
        };
        let e = eval_row(&e, &[], &Env::default()).expect_err(name);
        assert_eq!(e.detail.as_deref(), detail, "{name}");
    }
}
