//! `money` against recorded answers of Postgres 17: how it reads and prints
//! texts that are ordinary, at an edge or nearly right, its casts and
//! arithmetic at the limits, and amounts in words.

mod common;

use common::recorded;
use pscale_exec::expr::{BinaryOp, Expr, Func};
use pscale_exec::testgen::Rng;
use pscale_exec::types::{Datum, SqlType, TypeKind};

const TEXTS: &[&str] = &[
    "0",
    "1",
    "123.45",
    "$123.45",
    "$123,456.78",
    "-1",
    "-$1.5",
    "$-1.5",
    "- $ 1.5",
    " $ - $ 7",
    "(1)",
    "($2.50)",
    "(1",
    "1)",
    "1-",
    "1 -",
    "1$",
    "1 $ ",
    "+3",
    "+$3",
    "3+",
    "+-3",
    "-+3",
    "--3",
    "3--",
    "$$3",
    "$ $3",
    "$-$3",
    "$-$$3",
    "",
    " ",
    "$",
    "-",
    "(",
    "()",
    ".",
    ".5",
    "5.",
    "5.1",
    "5.123",
    "5.125",
    "5.124999",
    "5.1259",
    "-5.125",
    "0.005",
    "0.004",
    "-0.005",
    "1,2,3",
    ",",
    ",1",
    "1,",
    "1.,5",
    "1.5,5",
    "1.55,5",
    "1.55,9",
    "1.5.5",
    "1..5",
    "1 2",
    "1x",
    "x",
    "1e5",
    "0x10",
    "\t1\n",
    "\u{b}1\u{c}",
    "1\u{a0}",
    "€1",
    "١",
    "-(1)",
    "(-1)",
    "(+1)",
    "1.55-",
    "1.557-",
    "1.557 )$-+",
    "1.557(",
    "92233720368547758.07",
    "92233720368547758.074",
    "92233720368547758.075",
    "92233720368547758.08",
    "-92233720368547758.08",
    "-92233720368547758.084",
    "-92233720368547758.085",
    "-92233720368547758.09",
    "92233720368547758.08-",
    "922337203685477580",
    "9223372036854775807",
    "99999999999999999999",
    "000000000000000000000000000001",
    "92233720368547758",
    "92233720368547759",
    "$92,233,720,368,547,758.07",
    "878.08",
    "878.10",
    "1234567890",
    "123451234512345.12",
    // Past 64 bits by their last digit.
    "184467440737095516.15",
    "184467440737095516.16",
    "184467440737095516.25",
];

/// Cents that are printed or spelled with each kind of number.
const CENTS: &[i64] = &[
    0,
    1,
    2,
    10,
    11,
    20,
    21,
    30,
    99,
    100,
    101,
    110,
    199,
    200,
    1000,
    1100,
    1900,
    2000,
    2100,
    9900,
    10_000,
    10_100,
    11_000,
    11_100,
    11_900,
    12_000,
    12_100,
    13_000,
    99_900,
    99_999,
    100_000,
    100_100,
    110_000,
    1_234_567,
    10_000_000,
    100_000_000,
    100_000_100,
    123_456_789,
    100_000_000_000,
    100_000_000_000_000,
    1_234_567_890_123_456,
    100_000_000_000_000_000,
    9_007_199_254_740_993,
    900_719_925_474_099_300,
    i64::MAX,
    i64::MAX - 7,
];

fn typed(s: &str, kind: TypeKind) -> Expr {
    Expr::lit(Datum::Text(s.into())).cast(SqlType::of(kind))
}

fn cents(n: i64) -> Expr {
    Expr::lit(Datum::Word(TypeKind::Money, n))
}

#[test]
fn texts_read_as_recorded() {
    let mut rng = Rng::new(109);
    let mut cases: Vec<Expr> = TEXTS.iter().map(|s| typed(s, TypeKind::Money)).collect();
    // Texts of what an amount may be made of, in any order.
    let parts = [
        "$", "-", "+", "(", ")", " ", ",", ".", "0", "1", "5", "49", "123", "x",
    ];
    for _ in 0..400 {
        let n = 1 + rng.below(6);
        let s: String = (0..n)
            .map(|_| parts[rng.below(parts.len() as u64) as usize])
            .collect();
        cases.push(typed(&s, TypeKind::Money));
    }
    recorded::check("money", &cases);
}

#[test]
fn casts_and_arithmetic_are_as_recorded() {
    let money = SqlType::of(TypeKind::Money);
    let mut cases = Vec::new();
    let func = |name: &str, args: Vec<Expr>| {
        let kinds: Vec<TypeKind> = args.iter().map(|a| a.ty(&[]).unwrap().kind).collect();
        let func = Func::named(name, &kinds).expect("in the table");
        Expr::Func { func, args }
    };
    for n in CENTS.iter().flat_map(|n| [*n, -n - 1]) {
        cases.push(cents(n).cast(SqlType::TEXT));
        cases.push(cents(n).cast(SqlType::NUMERIC));
        cases.push(func("cash_words", vec![cents(n)]));
    }
    for s in [
        "0",
        "1.005",
        "-1.005",
        "1.0049",
        "92233720368547758.07",
        "92233720368547758.074",
        "92233720368547758.075",
        "-92233720368547758.085",
        "-92233720368547758.084",
        "1e30",
        "99999999999999999999999999999999999999",
        "NaN",
        "Infinity",
        "-Infinity",
        "0.00000000000000000001",
        "0.12345678901234567890123456789012345678",
        "1.2345678901234567890123456789012345678",
    ] {
        cases.push(typed(s, TypeKind::Numeric).cast(money));
    }
    for n in [0, 1, -1, i32::MAX, i32::MIN] {
        cases.push(Expr::lit(Datum::Int4(n)).cast(money));
    }
    for n in [
        0,
        1,
        -1,
        92_233_720_368_547_758,
        92_233_720_368_547_759,
        -92_233_720_368_547_759,
        i64::MAX,
        i64::MIN,
    ] {
        cases.push(Expr::lit(Datum::Int8(n)).cast(money));
    }
    let amounts = [
        0,
        1,
        -1,
        50,
        150,
        1000,
        -12_345,
        9_007_199_254_740_993,
        i64::MAX,
        i64::MIN,
        i64::MAX / 2 + 1,
    ];
    let ints = |k: TypeKind| {
        let of: &[&str] = match k {
            TypeKind::Int2 => &["0", "1", "-1", "2", "-3", "32767", "-32768"],
            TypeKind::Int4 => &["0", "1", "-1", "2", "-3", "2147483647", "-2147483648"],
            TypeKind::Int8 => &[
                "0",
                "1",
                "-1",
                "2",
                "-3",
                "9223372036854775807",
                "-9223372036854775808",
            ],
            _ => &[
                "0",
                "-0",
                "1",
                "-1",
                "0.5",
                "1.5",
                "0.333",
                "1e-10",
                "1e30",
                "2",
                "NaN",
                "Infinity",
                "-Infinity",
                "1e-320",
            ],
        };
        of.iter().map(move |s| typed(s, k))
    };
    let sizes = [
        ("int2", TypeKind::Int2),
        ("int4", TypeKind::Int4),
        ("int8", TypeKind::Int8),
        ("flt4", TypeKind::Float4),
        ("flt8", TypeKind::Float8),
    ];
    for a in amounts {
        for (short, k) in sizes {
            for n in ints(k) {
                cases.push(func(
                    &format!("cash_mul_{short}"),
                    vec![cents(a), n.clone()],
                ));
                cases.push(func(
                    &format!("cash_div_{short}"),
                    vec![cents(a), n.clone()],
                ));
                cases.push(func(&format!("{short}_mul_cash"), vec![n, cents(a)]));
            }
        }
        for b in amounts {
            for name in [
                "cash_pl",
                "cash_mi",
                "cash_div_cash",
                "cashlarger",
                "cashsmaller",
            ] {
                cases.push(func(name, vec![cents(a), cents(b)]));
            }
            for op in [BinaryOp::Lt, BinaryOp::Eq, BinaryOp::Ge] {
                cases.push(cents(a).binary(op, cents(b)));
            }
        }
    }
    recorded::check("money_functions", &cases);
}
