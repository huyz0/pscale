//! `real`, `char(n)`, `bytea`, `uuid` and `oid` against recorded answers of
//! Postgres 17: text input and output, casts, operators (AC-201, AC-203),
//! and the order of their values (AC-202).

mod common;

use common::recorded;
use pscale_exec::expr::{BinaryOp, Expr, Func, UnaryOp};
use pscale_exec::types::{Datum, SqlType, TypeKind};

fn text(s: &str) -> Expr {
    Expr::lit(Datum::Text(s.into()))
}

fn typed(s: &str, ty: SqlType) -> Expr {
    text(s).cast(ty)
}

const REALS: &[&str] = &[
    "0",
    "-0",
    "1.5",
    " 3.25 ",
    "0.1",
    "-34.84",
    "NaN",
    "nan",
    "Infinity",
    "-inf",
    "+inf",
    "3.4028235e38",
    "3.4028236e38",
    "3.40282356e38",
    "3.40282357e38",
    "1e39",
    "-1e39",
    "1e400",
    "1.17549435e-38",
    "1e-45",
    "7e-46",
    "7.1e-46",
    "1e-46",
    "1e-400",
    "16777216",
    "16777217",
    "33554435",
    "1000000",
    "999999",
    "123456",
    "1234567",
    "1e5",
    "1e6",
    "1e15",
    "1e16",
    "0.0001",
    "0.00001",
    "1.17549e-38",
    "8.5899345e9",
    "1.1754944e-38",
    "2.3509887e-38",
    "9.5367431640625e-7",
    "0x1p-149",
    "0x1p-150",
    "0x1.7ffffffp-149",
    "0x1.8p-149",
    "0x1.80000000000000001p-149",
    "0x1.0000010000000001p0",
    "0x1.000001p0",
    "0x1.000003p0",
    "0x0.fffffffp-126",
    "0x0p5000",
    "0x1.8p-150",
    "0x1p128",
    "0x1.fffffep127",
    "0x1.ffffffp127",
    "abc",
    "",
    "   ",
    "5.0.0",
    "5 . 0",
    "5. 0",
    "- 3.0",
    "123 5",
    "nanx",
    "infinit",
    ".5",
    "5.",
    ".",
    "e5",
    "1e",
    "0.1e-1",
    "123456789012345678901234567890",
    "0.3000000119",
    "2.0000001",
    "8388608.5",
    "0.333333343267440796",
    "1.00000001",
    "4.7019774e-38",
];

const BYTEAS: &[&str] = &[
    "",
    "abc",
    "\\x",
    "\\x00",
    "\\xDeAdBeEf",
    "\\x De Ad Be Ef ",
    "\\x De Ad Be E",
    "\\xDeAdBeEx",
    "\\x1",
    "\\x123",
    "\\\\",
    "\\",
    "\\1",
    "\\12",
    "\\123",
    "\\377",
    "\\400",
    "\\0001",
    "\\a",
    "a\\000b",
    "De\\123dBeEf",
    "De\\\\123dBeEf",
    "é",
    "\\X12",
    "\\x\t12\n34",
    "\\é",
    "\\xé1",
    "'",
    "tab\there",
    "\\x0",
    "\\x12 3",
    "\\x1 2",
];

const UUIDS: &[&str] = &[
    "11111111-1111-1111-1111-111111111111",
    "{22222222-2222-2222-2222-222222222222}",
    "3f3e3c3b3a3039383736353433a2313e",
    "3F3E3C3B-3A30-3938-3736-353433A2313E",
    "11111111-1111-1111-1111-111111111111F",
    "{11111111-1111-1111-1111-11111111111}",
    "111-11111-1111-1111-1111-111111111111",
    "{22222222-2222-2222-2222-222222222222 ",
    "11111111-1111-1111-G111-111111111111",
    "11+11111-1111-1111-1111-111111111111",
    "",
    "a0eebc999c0b4ef8bb6d6bb9bd380a11",
    "{a0eebc99-9c0b4ef8-bb6d6bb9-bd380a11}",
    "a0ee-bc99-9c0b-4ef8-bb6d-6bb9-bd38-0a11",
    " a0eebc999c0b4ef8bb6d6bb9bd380a11",
    "a0eebc999c0b4ef8bb6d6bb9bd380a11 ",
    "a0eebc999c0b4ef8bb6d6bb9bd380a1",
    "{}",
    "00000000-0000-0000-0000-000000000000",
    "ffffffffffffffffffffffffffffffff",
    "a0eebc999c0b4ef8bb6d6bb9bd380a11-",
];

const OIDS: &[&str] = &[
    "0",
    "1234",
    "1235",
    "987",
    "-1040",
    "99999999",
    "5     ",
    "   10  ",
    "	  	  15 	  ",
    "",
    "    ",
    "asdfasd",
    "99asdfasd",
    "5    d",
    "    5d",
    "5    5",
    " - 500",
    "32958209582039852935",
    "-23582358720398502385",
    "4294967295",
    "4294967296",
    "-1",
    "-2147483648",
    "-2147483649",
    "+7",
    "0x10",
    "010",
    "09",
    "0xg",
    "1_000",
    "-0",
    "0b1",
    "1.5",
];

const CHARS: &[&str] = &[
    "",
    " ",
    "a",
    "A",
    "1",
    "2",
    "ab",
    "abc",
    "abcd    ",
    "abcde",
    "    ",
    "      ",
    "é",
    "éa",
    "日本語",
    "日本語x",
    "a  b",
    "\t",
    "a\n",
    "  a",
    "true",
    "12",
    " 12 ",
];

/// Every value of the five types that converts, to use in casts.
fn values() -> Vec<(SqlType, Vec<&'static str>)> {
    vec![
        (
            SqlType::FLOAT4,
            vec![
                "0",
                "-0",
                "1",
                "0.5",
                "1.5",
                "2.5",
                "-2.5",
                "0.1",
                "32767.4",
                "32767.5",
                "-32768.5",
                "2147483520",
                "2147483648",
                "-2147483648",
                "9223371500000000000",
                "9223372036854775808",
                "-9223372036854775808",
                "NaN",
                "Infinity",
                "-Infinity",
                "3.4028235e38",
                "1e-45",
                "123456.7",
                "1e10",
                "1234567",
            ],
        ),
        (
            SqlType::bpchar(5),
            vec!["", "ab", " 12", "t", "1.5", "12", "\\x41", "é", "abcde"],
        ),
        (SqlType::BPCHAR, vec!["ab   ", "12 ", "  "]),
        (SqlType::BYTEA, vec!["", "\\x00", "ab", "\\xff", "1"]),
        (SqlType::UUID, vec!["a0eebc999c0b4ef8bb6d6bb9bd380a11"]),
        (
            SqlType::OID,
            vec!["0", "7", "2147483647", "2147483648", "4294967295"],
        ),
    ]
}

/// The casts Postgres has among the executed types, from each of these
/// five and to each of them.
fn casts(out: &mut Vec<Expr>) {
    use SqlType as T;
    for (from, vals) in values() {
        let to: &[SqlType] = match from {
            T::FLOAT4 => &[T::INT2, T::INT4, T::INT8, T::FLOAT8, T::NUMERIC, T::TEXT],
            T::OID => &[T::INT4, T::INT8, T::TEXT],
            // Strings convert to anything, by its input function.
            _ if from.kind.is_string() => &[
                T::TEXT,
                T::BPCHAR,
                T::INT4,
                T::FLOAT4,
                T::FLOAT8,
                T::NUMERIC,
                T::BOOL,
                T::BYTEA,
                T::OID,
                T::UUID,
                T::DATE,
            ],
            _ => &[T::TEXT],
        };
        for v in vals {
            for t in to
                .iter()
                .copied()
                .chain([T::varchar(3), T::bpchar(3), T::bpchar(8)])
            {
                // Past the 38 digits of the executor's `numeric` (OQ-53).
                if (v, t) == ("3.4028235e38", T::NUMERIC) {
                    continue;
                }
                out.push(typed(v, from).cast(t));
            }
        }
    }
    let sources: &[(SqlType, &[&str])] = &[
        (T::INT2, &["-1", "0", "32767"]),
        (
            T::INT4,
            &["-1", "0", "16777217", "2147483647", "-2147483648"],
        ),
        (
            T::INT8,
            &[
                "-1",
                "0",
                "16777217",
                "4294967295",
                "4294967296",
                "9223372036854775807",
            ],
        ),
    ];
    for (from, vals) in sources {
        for v in *vals {
            for t in [T::FLOAT4, T::OID, T::bpchar(2), T::bpchar(12)] {
                out.push(typed(v, *from).cast(t));
            }
        }
    }
    for v in [
        "0",
        "0.1",
        "1e39",
        "-1e39",
        "3.4028235677973366e38",
        "3.4028235677973362e38",
        "1e-46",
        "7.1e-46",
        "NaN",
        "Infinity",
        "-0",
        "16777217",
        "1.00000001",
    ] {
        out.push(typed(v, T::FLOAT8).cast(T::FLOAT4));
        // A numeric has no negative zero, and holds 38 digits here.
        if !v.contains("e3") {
            out.push(typed(v, T::NUMERIC).cast(T::FLOAT4));
        }
    }
    for v in ["1e37", "0.1234567890123456789012345678901234567"] {
        out.push(typed(v, T::NUMERIC).cast(T::FLOAT4));
    }
    for b in ["t", "f"] {
        out.push(typed(b, T::BOOL).cast(T::bpchar(3)));
        out.push(typed(b, T::BOOL).cast(T::bpchar(6)));
    }
    out.push(typed("2024-02-29", T::DATE).cast(T::bpchar(12)));
    out.push(typed("12.50", T::NUMERIC).cast(T::bpchar(6)));
}

const COMPARE: [BinaryOp; 6] = [
    BinaryOp::Eq,
    BinaryOp::Ne,
    BinaryOp::Lt,
    BinaryOp::Le,
    BinaryOp::Gt,
    BinaryOp::Ge,
];

fn operators(out: &mut Vec<Expr>) {
    let nums = [
        "0",
        "-0",
        "1",
        "-1.5",
        "0.1",
        "3e38",
        "1e-38",
        "1e-45",
        "NaN",
        "Infinity",
        "-Infinity",
    ];
    for a in nums {
        let x = typed(a, SqlType::FLOAT4);
        out.push(x.clone().unary(UnaryOp::Neg));
        out.push(Expr::Func {
            func: Func::named("abs", &[TypeKind::Float4]).unwrap(),
            args: vec![x.clone()],
        });
        for b in nums {
            let y = typed(b, SqlType::FLOAT4);
            for op in [BinaryOp::Add, BinaryOp::Sub, BinaryOp::Mul, BinaryOp::Div] {
                out.push(x.clone().binary(op, y.clone()));
            }
            for op in COMPARE {
                out.push(x.clone().binary(op, y.clone()));
            }
        }
    }
    let ordered: [(SqlType, &[&str]); 5] = [
        (SqlType::bpchar(4), &["", "a", "a\t", "ab", "b", "é", "a b"]),
        (SqlType::BPCHAR, &["", " ", "a", "a  ", "a\t", "a \t"]),
        (
            SqlType::BYTEA,
            &["", "\\x00", "\\x0000", "\\x01", "\\xff", "a", "aa"],
        ),
        (
            SqlType::UUID,
            &[
                "00000000000000000000000000000000",
                "00000000000000000000000000000001",
                "01000000000000000000000000000000",
                "80000000000000000000000000000000",
                "ffffffffffffffffffffffffffffffff",
            ],
        ),
        (
            SqlType::OID,
            &["0", "1", "2147483647", "2147483648", "4294967295"],
        ),
    ];
    for (ty, vals) in ordered {
        for a in vals {
            for b in vals {
                for op in COMPARE {
                    out.push(typed(a, ty).binary(op, typed(b, ty)));
                }
            }
        }
    }
    for v in ["", "\\x00ff", "abc"] {
        out.push(Expr::Func {
            func: Func::named("octet_length", &[TypeKind::Bytea]).unwrap(),
            args: vec![typed(v, SqlType::BYTEA)],
        });
        out.push(typed(v, SqlType::BYTEA).binary(BinaryOp::Concat, typed("\\x01", SqlType::BYTEA)));
    }
}

#[test]
fn types_match_recorded_postgres() {
    let mut out = Vec::new();
    for (ty, vals) in [
        (SqlType::FLOAT4, REALS),
        (SqlType::BYTEA, BYTEAS),
        (SqlType::UUID, UUIDS),
        (SqlType::OID, OIDS),
        (SqlType::BPCHAR, CHARS),
        (SqlType::bpchar(1), CHARS),
        (SqlType::bpchar(4), CHARS),
    ] {
        out.extend(vals.iter().map(|v| typed(v, ty)));
    }
    casts(&mut out);
    operators(&mut out);
    recorded::check("types", &out);
}
