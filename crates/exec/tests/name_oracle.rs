//! `name`, `"char"` and the encodings against recorded answers of Postgres 17:
//! where a long text is cut, every byte a `"char"` has, its casts at the
//! limits, and texts that are valid, or not, in one encoding and another.

mod common;

use common::recorded;
use pscale_exec::expr::{BinaryOp, Expr, Func};
use pscale_exec::types::{Datum, SqlType, TypeKind};

fn typed(s: &str, ty: impl Into<Option<SqlType>>) -> Expr {
    let e = Expr::lit(Datum::Text(s.into()));
    match ty.into() {
        Some(ty) => e.cast(ty),
        None => e,
    }
}

fn func(name: &str, args: Vec<Expr>) -> Expr {
    let kinds: Vec<TypeKind> = args.iter().map(|a| a.ty(&[]).unwrap().kind).collect();
    let func = Func::named(name, &kinds).expect("in the table");
    Expr::Func { func, args }
}

#[test]
fn names_are_cut_as_recorded() {
    let name = SqlType::of(TypeKind::Name);
    let mut texts: Vec<String> = ["", " ", "a", " a ", "é", "日本"].map(String::from).into();
    // Characters of each length that end at, before and after the last place.
    for c in ["x", "é", "日", "🦀"] {
        for before in [57, 58, 59, 60, 61, 62, 63, 64] {
            texts.push(format!("{}{c}{c}", "a".repeat(before)));
            texts.push(format!("{}  {c}", "a".repeat(before)));
        }
        texts.push(c.repeat(80));
    }
    let mut cases = Vec::new();
    for s in &texts {
        let of = |ty: SqlType| typed(s, ty).cast(name);
        cases.push(of(SqlType::TEXT).cast(SqlType::TEXT));
        cases.push(of(SqlType::of(TypeKind::Varchar)).cast(SqlType::varchar(3)));
        cases.push(of(SqlType::bpchar(66)).cast(SqlType::TEXT));
        cases.push(of(SqlType::TEXT).cast(SqlType::bpchar(5)));
        cases.push(of(SqlType::TEXT).binary(BinaryOp::Eq, typed(s, SqlType::TEXT)));
        cases.push(of(SqlType::TEXT).binary(BinaryOp::Lt, typed("a", name)));
    }
    recorded::check("names_cut", &cases);
}

#[test]
fn chars_are_as_recorded() {
    let char = SqlType::of(TypeKind::Char);
    let mut cases = Vec::new();
    // A carriage return is lost in the record.
    for n in (-130..130).filter(|n| *n != 13) {
        cases.push(Expr::lit(Datum::Int4(n)).cast(char));
    }
    for n in (1..=255u8).filter(|n| *n != 13) {
        let s = format!("\\{n:03o}");
        cases.push(typed(&s, char).cast(SqlType::of(TypeKind::Int4)));
        cases.push(typed(&s, char).cast(SqlType::TEXT));
        cases.push(typed(&s, char).binary(BinaryOp::Lt, typed("A", char)));
    }
    let texts = [
        "", " ", "ab", "é", "\\", "\\1", "\\12", "\\12x", "\\1234", "\\400", "\\777", "\\189",
        "\\18", "\\000", "\\x41",
    ];
    for s in texts {
        cases.push(typed(s, char));
        cases.push(
            typed(s, SqlType::TEXT)
                .cast(char)
                .cast(SqlType::of(TypeKind::Varchar)),
        );
        cases.push(typed(s, SqlType::bpchar(5)).cast(char));
        cases.push(
            typed(s, SqlType::of(TypeKind::Name))
                .cast(SqlType::TEXT)
                .cast(char),
        );
    }
    recorded::check("chars", &cases);
}

#[test]
fn encodings_are_read_and_written_as_recorded() {
    let encodings = [
        "UTF8",
        "utf-8",
        "Unicode",
        "LATIN1",
        "iso_8859-1",
        "ISO88591",
        "SQL_ASCII",
        "sqlascii",
        "",
        "-",
        "utf",
        "utf88",
        "latin",
        "latin11",
        "anamethatislongerthananyknownone",
    ];
    let bytes = [
        "",
        "a",
        "abc",
        "\\x00",
        "\\x610062",
        "\\x7f",
        "\\x80",
        "\\xbf",
        "\\xc080",
        "\\xc1bf",
        "\\xc280",
        "\\xc3bf61",
        "\\xc480",
        "\\xc3",
        "\\x61c3",
        "\\xc361",
        "\\xe0a080",
        "\\xe09f80",
        "\\xed9fbf",
        "\\xeda080",
        "\\xe282",
        "\\xe28261",
        "\\xe282ac",
        "\\xf0908080",
        "\\xf08f8080",
        "\\xf48fbfbf",
        "\\xf4908080",
        "\\xf0908061",
        "\\xf09080",
        "\\xf5808080",
        "\\xf8888080",
        "\\xff",
        "\\xfe61",
        "\\x61e9ff62",
        "\\x6162c3a96364e2809c",
    ];
    let mut cases = Vec::new();
    let bytea = SqlType::of(TypeKind::Bytea);
    for b in bytes {
        for e in encodings {
            // `psql` prints the last character of all as nothing, so only its length is recorded.
            if b != "\\xf48fbfbf" {
                cases.push(func("convert_from", vec![typed(b, bytea), typed(e, None)]));
            }
            cases.push(func("length", vec![typed(b, bytea), typed(e, None)]));
        }
        for (from, to) in [
            ("UTF8", "LATIN1"),
            ("LATIN1", "UTF8"),
            ("LATIN1", "SQL_ASCII"),
            ("SQL_ASCII", "LATIN1"),
            ("SQL_ASCII", "UTF8"),
            ("UTF8", "SQL_ASCII"),
            ("LATIN1", "LATIN1"),
            ("x", "UTF8"),
            ("UTF8", "x"),
        ] {
            let args = vec![typed(b, bytea), typed(from, None), typed(to, None)];
            cases.push(func("convert", args));
        }
    }
    for s in ["", "a", "é", "aéüb", "€", "a日", "ÿĀ", "🦀"] {
        for e in encodings {
            cases.push(func("convert_to", vec![typed(s, None), typed(e, None)]));
        }
    }
    recorded::check("encodings", &cases);
}
