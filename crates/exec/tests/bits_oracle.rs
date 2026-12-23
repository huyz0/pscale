//! `bit` and `bit varying` against recorded answers of Postgres 17: texts,
//! casts, lengths, order, and what their functions make of values that begin
//! and end anywhere in a byte.

mod common;

use common::recorded;
use pscale_exec::expr::{BinaryOp, Expr, Func};
use pscale_exec::testgen::Rng;
use pscale_exec::types::{Datum, SqlType, TypeKind};

const BIT: SqlType = SqlType::of(TypeKind::Bit);
const VARBIT: SqlType = SqlType::of(TypeKind::Varbit);

fn typed(s: &str, ty: SqlType) -> Expr {
    Expr::lit(Datum::Text(s.into())).cast(ty)
}

fn int(v: i32) -> Expr {
    Expr::lit(Datum::Int4(v))
}

fn call(oid: u32, args: &[&Expr]) -> Expr {
    Expr::Func {
        func: Func::by_oid(oid).expect("a function"),
        args: args.iter().map(|a| (*a).clone()).collect(),
    }
}

fn digits(rng: &mut Rng, n: u64) -> String {
    (0..n).map(|_| rng.pick(&['0', '1'])).collect()
}

/// Values of lengths about those of a byte and of eight.
fn values(rng: &mut Rng) -> Vec<String> {
    let mut all: Vec<String> = ["", "0", "1", "00000000", "11111111", "000000000"]
        .map(String::from)
        .to_vec();
    for n in [2, 7, 8, 9, 15, 17, 24, 31, 33, 63, 64, 65, 80, 131] {
        all.push(digits(rng, n));
    }
    all.push("1".repeat(65));
    all
}

#[test]
fn texts_and_casts_match_recorded_postgres() {
    let mut rng = Rng::new(3);
    let mut texts: Vec<String> = [
        "b101",
        "B",
        "x",
        "X",
        "xF",
        "Xf0a",
        "x0123456789abcdefABCDEF",
        "xg",
        "x1g",
        "xg1",
        "x 1",
        "12",
        "1b",
        " 1",
        "1 ",
        "0b1",
        "0x1",
        "2",
        "é1",
        "1é",
        "x1日",
        "00000000é",
        "000000012",
        "bb1",
        "xx1",
        "-1",
    ]
    .map(String::from)
    .to_vec();
    texts.extend(values(&mut rng));
    let mut out = Vec::new();
    for s in &texts {
        for ty in [BIT, VARBIT] {
            let v = typed(s, ty);
            out.push(v.clone().cast(SqlType::TEXT));
            out.push(v.clone().cast(SqlType::varchar(5)));
            for typmod in [1, 8, 9, 64, 70] {
                out.push(v.clone().cast(SqlType { typmod, ..ty }));
            }
            out.push(v.clone().cast(BIT).cast(VARBIT));
            out.push(v);
        }
        for to in [SqlType::INT4, SqlType::INT8] {
            out.push(typed(s, BIT).cast(to));
        }
    }
    let ints = [0, 1, -1, 5, -5, i32::MIN, i32::MAX, 0x0F0F_1234];
    let longs = [0, 1, -1, i64::MIN, i64::MAX, -0x1234_5678_9ABC, 1 << 40];
    for typmod in [
        1, 7, 8, 9, 31, 32, 33, 39, 40, 41, 63, 64, 65, 71, 72, 73, 140,
    ] {
        let to = SqlType { typmod, ..BIT };
        out.extend(ints.map(|v| int(v).cast(to)));
        out.extend(longs.map(|v| Expr::lit(Datum::Int8(v)).cast(to)));
    }
    for typmod in [-1, 0, 3] {
        out.push(call(1683, &[&int(5), &int(typmod)]));
        out.push(call(2075, &[&Expr::lit(Datum::Int8(5)), &int(typmod)]));
    }
    recorded::check("bits", &out);
}

#[test]
fn functions_match_recorded_postgres() {
    let mut rng = Rng::new(5);
    let values = values(&mut rng);
    let mut out = Vec::new();
    let whole = [1812, 1681, 1682, 6162, 1676];
    for s in &values {
        let v = typed(s, BIT);
        out.extend(whole.map(|f| call(f, &[&v])));
        let n = s.len() as i32;
        let near = [
            i32::MIN,
            -9,
            -1,
            0,
            1,
            3,
            7,
            8,
            9,
            n - 1,
            n,
            n + 1,
            i32::MAX,
        ];
        for by in near {
            out.push(call(1677, &[&v, &int(by)]));
            out.push(call(1678, &[&v, &int(by)]));
            out.push(call(3032, &[&v, &int(by)]));
            out.push(call(1699, &[&v, &int(by)]));
            for to in [0, 1, 2] {
                out.push(call(3033, &[&v, &int(by), &int(to)]));
            }
            let len = rng.pick(&near);
            out.push(call(1680, &[&v, &int(by), &int(len)]));
            let len = rng.below(20) as i32;
            out.push(call(1680, &[&v, &int(by), &int(len)]));
            for explicit in [true, false] {
                let explicit = Expr::lit(Datum::Bool(explicit));
                if by < 1000 {
                    out.push(call(1685, &[&v, &int(by), &explicit]));
                }
                out.push(call(1687, &[&typed(s, VARBIT), &int(by), &explicit]));
            }
        }
    }
    let compare = [
        BinaryOp::Eq,
        BinaryOp::Ne,
        BinaryOp::Lt,
        BinaryOp::Le,
        BinaryOp::Gt,
        BinaryOp::Ge,
    ];
    let mut others = values.clone();
    others.extend(["01", "10", "0000000", "1111111", "111111110"].map(String::from));
    for a in &others {
        for b in &others {
            let (x, y) = (typed(a, BIT), typed(b, BIT));
            out.extend(compare.map(|op| x.clone().binary(op, y.clone())));
            for f in [1673, 1674, 1675, 1698] {
                out.push(call(f, &[&x, &y]));
            }
            let (x, y) = (typed(a, VARBIT), typed(b, VARBIT));
            out.push(x.clone().binary(rng.pick(&compare), y.clone()));
            out.push(call(1679, &[&x, &y]));
        }
    }
    for _ in 0..900 {
        let len = [1, 5, 9, 12, 40, 64, 90, 130];
        let n = rng.pick(&len);
        let a = digits(&mut rng, n);
        let n = rng.pick(&len[..5]);
        let b = digits(&mut rng, n);
        let (x, y) = (typed(&a, BIT), typed(&b, BIT));
        let start = rng.below(a.len() as u64 + 3) as i32;
        let n = rng.pick(&[-7, 0, 1, 5, 9, 30, i32::MAX]);
        out.push(call(3031, &[&x, &y, &int(start)]));
        out.push(call(3030, &[&x, &y, &int(start), &int(n)]));
        // A part of it, or of it but for a bit.
        let from = rng.below(a.len() as u64) as usize;
        let to = from + 1 + rng.below((a.len() - from) as u64) as usize;
        let mut part = a[from..to].to_string();
        if rng.chance(3) {
            part.pop();
            part.push('1');
        }
        out.push(call(1698, &[&x, &typed(&part, BIT)]));
        out.push(call(
            1673,
            &[&x, &typed(&digits(&mut rng, a.len() as u64), BIT)],
        ));
        out.push(call(
            1674,
            &[&x, &typed(&digits(&mut rng, a.len() as u64), BIT)],
        ));
        out.push(call(
            1675,
            &[&x, &typed(&digits(&mut rng, a.len() as u64), BIT)],
        ));
    }
    recorded::check("bits_functions", &out);
}
