//! Random batches and typed expressions with Postgres's edge values, for
//! the twin tests, the oracle and the fuzzer. Seeded, so a failure names
//! its seed.

mod aggs;
mod json;
pub mod plan_sql;
pub mod source;
pub mod sql;
pub mod suite;

pub use aggs::{random_aggs, random_ordered, random_sets, random_spreads};
pub use json::json;

use crate::batch::{Batch, Column};
use crate::expr::{BinaryOp, Expr, Func, UnaryOp};
use crate::scalar::json::jsonb_in;
use crate::scalar::jsonpath::jsonpath_in;
use crate::scalar::net::Net;
use crate::types::{Datum, Field, Interval, Numeric, Schema, SqlType, TimeTz, TypeKind};

/// A call of the function of this name on arguments of these kinds.
///
/// # Panics
///
/// If the executor has no such function.
pub fn call(name: &str, kinds: &[TypeKind], args: Vec<Expr>) -> Expr {
    let func = Func::named(name, kinds).unwrap_or_else(|| panic!("no {name} of {kinds:?}"));
    Expr::Func { func, args }
}

/// xorshift64*: small, seeded, good enough to pick test cases.
#[derive(Clone, Debug)]
pub struct Rng(u64);

impl Rng {
    /// A generator from a seed (zero is remapped).
    pub fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    /// The next 64 random bits.
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Uniform in `0..n` (n > 0).
    pub fn below(&mut self, n: u64) -> u64 {
        self.next_u64() % n
    }

    /// True one time in `n`.
    pub fn chance(&mut self, n: u64) -> bool {
        self.below(n) == 0
    }

    /// One of the items.
    pub fn pick<T: Clone>(&mut self, items: &[T]) -> T {
        items[self.below(items.len() as u64) as usize].clone()
    }
}

/// The column types of a random batch, one of each executed kind and two
/// integers, so expressions can mix columns.
pub fn schema() -> Schema {
    [
        ("b", SqlType::BOOL),
        ("s2", SqlType::INT2),
        ("i", SqlType::INT4),
        ("j", SqlType::INT4),
        ("l", SqlType::INT8),
        ("f", SqlType::FLOAT8),
        ("n", SqlType::NUMERIC),
        ("t", SqlType::TEXT),
        ("d", SqlType::DATE),
        ("g", SqlType::FLOAT4),
        ("c", SqlType::bpchar(4)),
        ("y", SqlType::BYTEA),
        ("u", SqlType::UUID),
        ("o", SqlType::OID),
        ("m", SqlType::TIME),
        ("z", SqlType::TIMETZ),
        ("w", SqlType::TIMESTAMPTZ),
        ("v", SqlType::INTERVAL),
    ]
    .into_iter()
    .map(|(n, ty)| Field::new(n, ty, true))
    .collect()
}

/// A random non-null value of a kind, edge values favoured.
pub fn value(rng: &mut Rng, kind: TypeKind) -> Datum {
    let edge = rng.chance(4);
    match kind {
        TypeKind::Bool => Datum::Bool(rng.chance(2)),
        TypeKind::Int2 => Datum::Int2(if edge {
            rng.pick(&[i16::MIN, i16::MAX, 0, -1, 1])
        } else {
            rng.below(200) as i16 - 100
        }),
        TypeKind::Int4 => Datum::Int4(if edge {
            rng.pick(&[i32::MIN, i32::MAX, 0, -1, 1, 46_341])
        } else {
            rng.below(2000) as i32 - 1000
        }),
        TypeKind::Int8 => Datum::Int8(if edge {
            rng.pick(&[i64::MIN, i64::MAX, 0, -1, 1, 3_037_000_500])
        } else {
            rng.below(100_000) as i64 - 50_000
        }),
        TypeKind::Float8 => Datum::Float8(if edge {
            rng.pick(&[
                f64::NAN,
                f64::INFINITY,
                f64::NEG_INFINITY,
                -0.0,
                0.0,
                1e308,
                1e-308,
                0.1,
                2.5,
                -3.5,
            ])
        } else {
            (rng.below(20_000) as f64 - 10_000.0) / 8.0
        }),
        TypeKind::Numeric => Datum::Numeric(Numeric {
            mantissa: rng.below(2_000_000) as i128 - 1_000_000,
            scale: rng.below(4) as u16,
        }),
        TypeKind::Text => Datum::Text(
            rng.pick(&[
                "", "a", "ab", "AbC", "é", "ab%", "_x", "10", " 7 ", "x\\y", "true",
            ])
            .into(),
        ),
        TypeKind::Date => Datum::Date(if edge {
            rng.pick(&[i32::MIN, i32::MAX, 0, -730_120, 2_000_000])
        } else {
            rng.below(40_000) as i32 - 20_000
        }),
        TypeKind::Float4 => Datum::Float4(if edge {
            rng.pick(&[
                f32::NAN,
                f32::INFINITY,
                f32::NEG_INFINITY,
                -0.0,
                0.0,
                3e38,
                1e-38,
                1e-45,
                0.1,
                16_777_216.0,
                -3.5,
            ])
        } else {
            (rng.below(20_000) as f32 - 10_000.0) / 8.0
        }),
        // Padded to the four characters of the batch's column.
        TypeKind::Bpchar => Datum::Bpchar(
            rng.pick(&[
                "    ", "a   ", "ab  ", "AbC ", "é   ", "a\u{1}  ", "ab% ", "10  ",
            ])
            .into(),
        ),
        TypeKind::Bytea => Datum::Bytea(
            rng.pick(&[
                &b""[..],
                b"\0",
                b"\0\0",
                b"a",
                b"ab",
                b"\xff",
                b"\\x",
                b"0123456789abcdef0",
            ])
            .into(),
        ),
        TypeKind::Uuid => {
            let mut u = [0u8; 16];
            if edge {
                u = [rng.pick(&[0, 0xff]); 16];
            }
            // One byte that differs, at either end, so ties and near
            // misses are common.
            u[rng.pick(&[0, 7, 8, 15])] = rng.below(4) as u8 * 0x55;
            Datum::Uuid(u)
        }
        TypeKind::Oid => Datum::Oid(if edge {
            rng.pick(&[0, 1, u32::MAX, i32::MAX as u32, i32::MAX as u32 + 1])
        } else {
            rng.below(2000) as u32
        }),
        TypeKind::Inet | TypeKind::Cidr => {
            let v6 = rng.chance(3);
            let width = if v6 { 128 } else { 32 };
            let addr = u128::from(rng.pick(&[0u32, 0x0A00_0000, 0x0A80_0001, u32::MAX])) << 96;
            let net = Net {
                v6,
                bits: rng.pick(&[0, 8, 9, 24, width]),
                addr: addr | u128::from(v6),
            };
            match kind {
                TypeKind::Cidr => net.network().datum(kind),
                _ => net.datum(kind),
            }
        }
        TypeKind::Macaddr => Datum::Word(
            kind,
            rng.pick(&[0, 1, 0x0800_2B01_0203, 3 << 46, (1 << 48) - 1]),
        ),
        TypeKind::Macaddr8 => Datum::Word(
            kind,
            rng.pick(&[0, -1, i64::MIN, i64::MAX, 0x0800_2BFF_FE01_0203]),
        ),
        TypeKind::Time => Datum::Time(time_of_day(rng, edge)),
        // Many at one instant on different clocks, which are not equal.
        TypeKind::TimeTz => {
            let hours = rng.below(5) as i32 - 2;
            let day = 86_400_000_000;
            let at = time_of_day(rng, edge) / 2 + day / 4;
            Datum::TimeTz(TimeTz {
                micros: at - i64::from(hours) * 3_600_000_000,
                zone: hours * 3_600,
            })
        }
        TypeKind::Timestamp => Datum::Timestamp(instant(rng, edge)),
        TypeKind::TimestampTz => Datum::TimestampTz(instant(rng, edge)),
        // Many of one length in different parts, which are equal.
        TypeKind::Interval => Datum::Interval(if edge {
            rng.pick(&[
                Interval::INFINITY,
                Interval::NEG_INFINITY,
                Interval::default(),
                Interval::of_span(1),
            ])
        } else {
            let days = rng.below(4) as i32 * 30 - 30;
            let split = rng.below(3) as i32 - 1;
            Interval {
                months: split,
                days: days - split * 30,
                micros: rng.pick(&[0, 0, 1_500_000]),
            }
        }),
        TypeKind::Json => Datum::Json(json(rng).into()),
        TypeKind::Jsonb => jsonb_in(&json(rng), None).expect("JSON"),
        TypeKind::JsonPath => jsonpath_in(rng.pick(&JSONPATHS), None).expect("a path"),
        _ => unreachable!("no generator for {kind:?}"),
    }
}

/// Paths, the last of which is not kept as it is printed.
const JSONPATHS: [&str; 7] = [
    "$",
    "strict $.a[*] ? (@ > 1 && @ < 1.50)",
    "lax $.\"a b\".**{1 to last}.size()",
    "$.a like_regex \"^A\" flag \"iq\"",
    "-$x + (1).type()",
    "$[0, 2 to last]",
    "$[(1 + 2).abs()]",
];

fn time_of_day(rng: &mut Rng, edge: bool) -> i64 {
    if edge {
        rng.pick(&[0, 1, 86_399_999_999, 86_400_000_000])
    } else {
        rng.below(48) as i64 * 1_800_000_000
    }
}

fn instant(rng: &mut Rng, edge: bool) -> i64 {
    if edge {
        rng.pick(&[
            i64::MIN,
            i64::MAX,
            0,
            -1,
            -211_813_488_000_000_000,
            9_223_371_331_199_999_999,
        ])
    } else {
        (rng.below(2_000) as i64 - 1_000) * 43_200_500_000
    }
}

/// A batch of `n` rows over [`schema`], about one value in seven null.
pub fn random_batch(rng: &mut Rng, n: usize) -> (Schema, Batch) {
    let s = schema();
    let cols = s
        .iter()
        .map(|f| {
            let d: Vec<Datum> = (0..n)
                .map(|_| {
                    if rng.chance(7) {
                        Datum::Null
                    } else {
                        value(rng, f.ty.kind)
                    }
                })
                .collect();
            Column::from_datums(f.ty, &d).expect("generated values fit")
        })
        .collect();
    (s, Batch::new(cols, n))
}

fn leaf(rng: &mut Rng, schema: &[Field], ty: SqlType) -> Expr {
    let cols: Vec<usize> = (0..schema.len())
        .filter(|&i| schema[i].ty.kind == ty.kind)
        .collect();
    if !cols.is_empty() && !rng.chance(3) {
        return Expr::col(rng.pick(&cols));
    }
    if rng.chance(8) {
        return Expr::null(ty);
    }
    Expr::Literal {
        value: value(rng, ty.kind),
        ty: SqlType::of(ty.kind),
    }
}

const COMPARABLE: [SqlType; 13] = [
    SqlType::BOOL,
    SqlType::INT2,
    SqlType::INT4,
    SqlType::INT8,
    SqlType::FLOAT8,
    SqlType::NUMERIC,
    SqlType::TEXT,
    SqlType::DATE,
    SqlType::FLOAT4,
    SqlType::BPCHAR,
    SqlType::BYTEA,
    SqlType::UUID,
    SqlType::OID,
];

/// A random expression of type `ty` over `schema`, at most `depth` deep.
pub fn random_expr(rng: &mut Rng, schema: &[Field], ty: SqlType, depth: u32) -> Expr {
    if depth == 0 || rng.chance(4) {
        return leaf(rng, schema, ty);
    }
    let sub = |rng: &mut Rng, t: SqlType| random_expr(rng, schema, t, depth - 1);
    let k = ty.kind;
    match (k, rng.below(6)) {
        (TypeKind::Bool, 0) => {
            let t = rng.pick(&COMPARABLE);
            let op = rng.pick(&[
                BinaryOp::Eq,
                BinaryOp::Ne,
                BinaryOp::Lt,
                BinaryOp::Le,
                BinaryOp::Gt,
                BinaryOp::Ge,
                BinaryOp::IsDistinctFrom,
                BinaryOp::IsNotDistinctFrom,
            ]);
            sub(rng, t).binary(op, sub(rng, t))
        }
        (TypeKind::Bool, 1) => {
            let args = (0..2 + rng.below(2)).map(|_| sub(rng, ty)).collect();
            if rng.chance(2) {
                Expr::And(args)
            } else {
                Expr::Or(args)
            }
        }
        (TypeKind::Bool, 2) => {
            let t = rng.pick(&COMPARABLE);
            let op = rng.pick(&[UnaryOp::IsNull, UnaryOp::IsNotNull]);
            sub(rng, t).unary(op)
        }
        (TypeKind::Bool, 3) => {
            let op = rng.pick(&[
                UnaryOp::Not,
                UnaryOp::IsTrue,
                UnaryOp::IsNotTrue,
                UnaryOp::IsFalse,
                UnaryOp::IsNotFalse,
            ]);
            sub(rng, ty).unary(op)
        }
        (TypeKind::Bool, 4) => {
            let t = rng.pick(&COMPARABLE);
            let list = (0..1 + rng.below(3)).map(|_| sub(rng, t)).collect();
            Expr::InList {
                arg: Box::new(sub(rng, t)),
                list,
                negated: rng.chance(2),
            }
        }
        (TypeKind::Bool, _) => {
            let op = rng.pick(&[
                BinaryOp::Like,
                BinaryOp::NotLike,
                BinaryOp::ILike,
                BinaryOp::NotILike,
            ]);
            sub(rng, SqlType::TEXT).binary(op, sub(rng, SqlType::TEXT))
        }
        (TypeKind::Text, 0) => sub(rng, ty).binary(BinaryOp::Concat, sub(rng, ty)),
        (TypeKind::Text, 1) => call(rng.pick(&["lower", "upper"]), &[k], vec![sub(rng, ty)]),
        (TypeKind::Text, 2) => {
            let mut args = vec![sub(rng, ty), small_int(rng)];
            if rng.chance(2) {
                args.push(small_int(rng));
            }
            let kinds = [k, TypeKind::Int4, TypeKind::Int4];
            call("substr", &kinds[..args.len()], args)
        }
        (TypeKind::Text, 3) => {
            let from = rng.pick(&COMPARABLE);
            sub(rng, from).cast(SqlType::TEXT)
        }
        (_, 0) if k.is_numeric() => {
            let mut ops = vec![BinaryOp::Add, BinaryOp::Sub, BinaryOp::Mul, BinaryOp::Div];
            if !matches!(k, TypeKind::Float4 | TypeKind::Float8) {
                ops.push(BinaryOp::Mod);
            }
            let op = rng.pick(&ops);
            sub(rng, ty).binary(op, sub(rng, ty))
        }
        (_, 1) if k.is_numeric() => {
            if rng.chance(2) {
                sub(rng, ty).unary(UnaryOp::Neg)
            } else {
                call("abs", &[k], vec![sub(rng, ty)])
            }
        }
        (_, 2) if k.is_numeric() => {
            let from = rng.pick(&[
                SqlType::INT2,
                SqlType::INT4,
                SqlType::INT8,
                SqlType::FLOAT4,
                SqlType::FLOAT8,
                SqlType::NUMERIC,
                SqlType::TEXT,
            ]);
            sub(rng, from).cast(ty)
        }
        (TypeKind::Oid, 0..=2) => {
            let from = rng.pick(&[SqlType::INT2, SqlType::INT4, SqlType::INT8, SqlType::TEXT]);
            sub(rng, from).cast(ty)
        }
        (TypeKind::Bytea, 0) => sub(rng, ty).binary(BinaryOp::Concat, sub(rng, ty)),
        (TypeKind::Bpchar, 0..=2) => {
            let from = rng.pick(&[SqlType::TEXT, SqlType::BPCHAR, SqlType::INT4]);
            let n = 1 + rng.below(5) as i32;
            sub(rng, from).cast(SqlType::bpchar(n))
        }
        (TypeKind::Int4, 3) => {
            let text = sub(rng, SqlType::TEXT);
            call("char_length", &[TypeKind::Text], vec![text])
        }
        (TypeKind::Float8, 3) => {
            let name = rng.pick(&["floor", "ceil", "round", "sqrt"]);
            call(name, &[k], vec![sub(rng, ty)])
        }
        (_, 4) => {
            let whens = (0..1 + rng.below(2))
                .map(|_| (sub(rng, SqlType::BOOL), sub(rng, ty)))
                .collect();
            let otherwise = rng.chance(2).then(|| Box::new(sub(rng, ty)));
            Expr::Case {
                operand: None,
                whens,
                otherwise,
            }
        }
        (_, 5) if rng.chance(2) => Expr::NullIf {
            left: Box::new(sub(rng, ty)),
            right: Box::new(sub(rng, ty)),
        },
        (_, 5) => Expr::Extreme {
            greatest: rng.chance(2),
            args: (0..1 + rng.below(3)).map(|_| sub(rng, ty)).collect(),
        },
        _ => Expr::Coalesce((0..2).map(|_| sub(rng, ty)).collect()),
    }
}

fn small_int(rng: &mut Rng) -> Expr {
    Expr::lit(Datum::Int4(rng.below(7) as i32 - 2))
}
