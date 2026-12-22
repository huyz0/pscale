//! Every function of the table against recorded answers of Postgres 17:
//! its name, what it takes and what it gives, on values that are ordinary,
//! at an edge or refused (AC-205).

mod common;

use common::recorded;
use pscale_exec::expr::{Expr, Func};
use pscale_exec::testgen::Rng;
use pscale_exec::types::{Datum, SqlType, TypeKind};

/// Values of each kind an argument can be, as text.
fn values(func: Func, kind: TypeKind) -> &'static [&'static str] {
    match kind {
        TypeKind::Int2 => &["0", "1", "-7", "12", "32767", "-32768"],
        // Not the most digits there can be: `numeric` has 38 here.
        TypeKind::Int4 if matches!(func.args(), [TypeKind::Numeric, _]) => &[
            "0",
            "1",
            "2",
            "3",
            "5",
            "-1",
            "-2",
            "-3",
            "30",
            "-2147483648",
        ],
        TypeKind::Int4 => &[
            "0",
            "1",
            "2",
            "3",
            "-1",
            "-2",
            "6",
            "10",
            "2147483647",
            "-2147483648",
        ],
        TypeKind::Int8 => &[
            "0",
            "1",
            "5",
            "7",
            "-6",
            "33",
            "4294967296",
            "9223372036854775807",
            "-9223372036854775808",
        ],
        TypeKind::Float4 => &["0", "-0", "1.5", "-2.25", "NaN", "-Infinity"],
        TypeKind::Float8 => match func.name() {
            "acosd" | "asind" | "atand" | "atan2d" | "acos" | "asin" | "atanh" | "acosh" => &[
                "0",
                "-0",
                "0.5",
                "-0.5",
                "1",
                "-1",
                "0.7071067811865476",
                "0.3",
                "-0.9",
                "1e-10",
                "1.0000001",
                "2",
                "3.5",
                "1e9",
                "NaN",
                "Infinity",
                "-Infinity",
            ],
            "cosd" | "sind" | "tand" | "cotd" => &[
                "0", "-0", "30", "45", "60", "90", "120", "135", "180", "-90", "-30", "270", "330",
                "360", "725", "1e-10", "12.5", "NaN", "Infinity",
            ],
            _ => &[
                "0",
                "-0",
                "1",
                "-1",
                "0.5",
                "-0.5",
                "1.5",
                "2.5",
                "-2.5",
                "3",
                "10",
                "100",
                "-7.25",
                "1e-10",
                "1e-300",
                "1e300",
                "-1e300",
                "709",
                "1000",
                "-1000",
                "NaN",
                "Infinity",
                "-Infinity",
            ],
        },
        TypeKind::Numeric => &[
            "0",
            "0.00",
            "1",
            "-1",
            "2.5",
            "-2.5",
            "0.5",
            "-0.05",
            "12.3400",
            "1234.5678",
            "-99.995",
            "100",
            "7",
            "NaN",
            "Infinity",
            "-Infinity",
        ],
        TypeKind::Text | TypeKind::Bpchar => match func.name() {
            "encode" => &["hex", "BASE64", "escape", "é"],
            "decode" => &[
                "",
                "hex",
                "base64",
                "Escape",
                "00ff 7F",
                "abc",
                "é",
                "YWJj\nZGVm",
                "YQ==",
                "YWI=",
                "YQ=",
                "Y=Q=",
                "YQ=b",
                "=",
                "YWJjé",
                "a\\\\b\\101",
                "a\\x",
                "\\400",
            ],
            "unistr" => &[
                "",
                "abc",
                "d\\0061t\\+000061",
                "\\\\",
                "\\D83D\\DE00",
                "\\uD83D\\U0000DE00",
                "\\D83D",
                "\\D83Dx",
                "\\DE00",
                "\\0000",
                "\\+110000",
                "\\00g1",
                "\\u12",
                "\\D83D\\\\",
                "a\\",
            ],
            "quote_ident" => &[
                "", "abc", "Abc", "a b", "select", "abort", "a\"b", "_x1", "1x", "é", "int",
            ],
            "split_part" => &["a,b,,c", ",", "", ",,", "b", "é,é"],
            _ => &[
                "",
                "abc",
                "Hello wORLD-x9",
                "  two  ",
                "ab",
                "é",
                "aéüb",
                "aaaa",
                "a",
                "日本語",
                "it's \\ \"q\"",
                "b",
            ],
        },
        TypeKind::Bytea => &[
            "",
            "\\x00",
            "\\x0001ff",
            "\\xff5c41",
            "\\x01",
            "abcabc",
            "bc",
            "Lorem ipsum dolor sit amet, consectetur adipiscing elit",
        ],
        other => unreachable!("no function takes {other:?}"),
    }
}

/// The most calls of one function.
const CALLS: usize = 100;

fn typed(v: &str, kind: TypeKind) -> Expr {
    Expr::lit(Datum::Text(v.into())).cast(SqlType::of(kind))
}

/// Calls on every combination of the values, or on some of them where
/// there are too many.
fn calls(func: Func, rng: &mut Rng, out: &mut Vec<Expr>) {
    let pools: Vec<_> = func.args().iter().map(|k| values(func, *k)).collect();
    let all: usize = pools.iter().map(|p| p.len()).product();
    for n in 0..all.min(CALLS) {
        let mut at = if all <= CALLS {
            n
        } else {
            rng.below(all as u64) as usize
        };
        let mut args = Vec::new();
        for (pool, kind) in pools.iter().zip(func.args()) {
            args.push(typed(pool[at % pool.len()], *kind));
            at /= pool.len();
        }
        out.push(Expr::Func { func, args });
    }
    // A strict function of any null is null; the others say.
    for null in 0..func.args().len() {
        let args = func.args().iter().zip(&pools).enumerate();
        let args = args.map(|(i, (kind, pool))| {
            if i == null {
                Expr::null(SqlType::of(*kind))
            } else {
                typed(pool[0], *kind)
            }
        });
        out.push(Expr::Func {
            func,
            args: args.collect(),
        });
    }
}

#[test]
fn functions_match_recorded_postgres() {
    let mut rng = Rng::new(1);
    let mut out = Vec::new();
    for func in Func::all().filter(|f| f.is_strict() || f.name() == "quote_nullable") {
        calls(func, &mut rng, &mut out);
    }
    recorded::check_near("functions", &out);
}

/// Arguments of any type: values, and nulls.
fn mixed() -> Vec<Expr> {
    vec![
        typed("a'b\\", TypeKind::Text),
        Expr::null(SqlType::TEXT),
        typed("t", TypeKind::Bool),
        typed("-12", TypeKind::Int4),
        typed("1.50", TypeKind::Numeric),
        typed("0.1", TypeKind::Float8),
        typed("ab", TypeKind::Text).cast(SqlType::bpchar(4)),
        typed("\\x00ff", TypeKind::Bytea),
        Expr::null(SqlType::INT4),
        typed("2024-02-29", TypeKind::Date),
    ]
}

#[test]
fn functions_of_any_type_match_recorded_postgres() {
    let mut out = Vec::new();
    let mut call = |oid: u32, args: Vec<Expr>| {
        let func = Func::by_oid(oid).expect("in the table");
        out.push(Expr::Func { func, args });
    };
    for from in 0..mixed().len() {
        for len in 1..=mixed().len() - from {
            let args = mixed()[from..from + len].to_vec();
            for oid in [438, 440, 3058] {
                call(oid, args.clone());
            }
            let by = |by: Expr| std::iter::once(by).chain(args.clone()).collect();
            call(3059, by(typed(", ", TypeKind::Text)));
            call(3059, by(Expr::null(SqlType::TEXT)));
        }
    }
    let formats = [
        "",
        "plain",
        "%%",
        "%",
        "%s",
        "%I",
        "%L",
        "%s %s",
        "%2$s %1$s",
        "%3$s %s",
        "%2$s %s %s",
        "%0$s",
        "%9$s",
        "%10s|",
        "%-10s|",
        "%*s|",
        "%-*s|",
        "%*2$s|",
        "%4$*3$s|",
        "%4$-*3$L|",
        "%*0$s",
        "%*2s",
        "%*",
        "%5",
        "%1$",
        "%-",
        "%y",
        "%é",
        "%2$-5s|",
        "%1$s",
        "%99999999999s",
        "%--5s|",
        "%-5$s",
        "é%5sé",
        "%*4$s",
        "%1$*1$s",
        "%5$s",
        "%5$I",
        "%6$L",
    ];
    for f in formats {
        for from in 0..mixed().len() {
            let args = mixed().into_iter().skip(from).take(5);
            let args = std::iter::once(typed(f, TypeKind::Text)).chain(args);
            call(3539, args.collect());
        }
        call(3540, vec![typed(f, TypeKind::Text)]);
    }
    call(
        3539,
        vec![Expr::null(SqlType::TEXT), typed("1", TypeKind::Int4)],
    );
    recorded::check("functions_any", &out);
}
