//! Values functions are given: the ordinary, the largest and the odd ones.

use crate::error::ExecError;
use crate::testgen::Rng;
use crate::types::array::{Dim, build};
use crate::types::{Datum, Interval, Numeric, TimeTz, TypeKind};

/// A value a function may be given; seldom one that takes much memory.
pub(super) fn value(kind: TypeKind, rng: &mut Rng) -> Datum {
    if rng.chance(8) {
        return Datum::Null;
    }
    let small = rng.below(12) as i32 - 3;
    let words = [
        "",
        "a",
        "ab",
        "é",
        "日本",
        "hex",
        "base64",
        "00ff",
        "EST",
        "Europe/Paris",
        "\\0061",
        " x ",
        "YQ==",
        "epoch",
        "week",
        "Hour",
        "decade",
        "FM9,990.0",
        "S999",
        "YYYY-MM-DD",
        "FMDay HH12 AM",
        "12.5",
        "2024-02-29",
        "(.)|x*",
        "gi",
        "\\1",
    ];
    let word = || rng.clone().pick(&words);
    match kind {
        TypeKind::Int2 => Datum::Int2(small as i16),
        TypeKind::Int4 => Datum::Int4(small),
        TypeKind::Int8 => Datum::Int8(small.into()),
        TypeKind::Float4 => Datum::Float4(small as f32 / 4.0),
        TypeKind::Float8 => Datum::Float8(f64::from(small) / 4.0),
        TypeKind::Numeric => Datum::Numeric(rng.pick(&[
            Numeric {
                mantissa: small.into(),
                scale: 1,
            },
            Numeric::from_i64(small.into()),
            Numeric::NAN,
            Numeric::NEG_INFINITY,
            Numeric {
                mantissa: i128::MAX,
                scale: 0,
            },
            Numeric {
                mantissa: -i128::MAX,
                scale: rng.clone().pick(&[0, 38, 16_383]),
            },
        ])),
        TypeKind::Text | TypeKind::Name | TypeKind::PgNodeTree | TypeKind::Bm25Query => {
            Datum::Text(word().into())
        }
        TypeKind::Oid => Datum::Oid(small as u32),
        TypeKind::Regclass => Datum::Word(kind, small.into()),
        TypeKind::Bpchar => Datum::Bpchar(word().into()),
        TypeKind::Bytea => Datum::Bytea(word().as_bytes().into()),
        TypeKind::Date => Datum::Date(rng.pick(&[i32::MAX, i32::MIN, 0, -7, 8_800, 2_145_031_948])),
        TypeKind::Time => Datum::Time(rng.pick(&[0, 1, 86_400_000_000, 45_296_789_012])),
        TypeKind::TimeTz => Datum::TimeTz(TimeTz {
            micros: rng.pick(&[0, 86_400_000_000, 45_296_789_012]),
            zone: small * 3_600,
        }),
        TypeKind::Timestamp => Datum::Timestamp(time(rng)),
        TypeKind::TimestampTz => Datum::TimestampTz(time(rng)),
        TypeKind::Interval => Datum::Interval(rng.pick(&[
            Interval::INFINITY,
            Interval::NEG_INFINITY,
            Interval {
                months: small,
                days: -small,
                micros: 86_399_999_999 * i64::from(small),
            },
            Interval {
                months: i32::MAX,
                days: small,
                micros: 0,
            },
        ])),
        // A version and a variant.
        TypeKind::Uuid => {
            let mut v = [small as u8; 16];
            v[6] = rng.pick(&[0x1F, 0x40]);
            v[8] = rng.pick(&[0x80, 0]);
            Datum::Uuid(v)
        }
        TypeKind::Bool
        | TypeKind::Json
        | TypeKind::Jsonb
        | TypeKind::JsonPath
        | TypeKind::Inet
        | TypeKind::Cidr
        | TypeKind::Macaddr
        | TypeKind::Macaddr8
        | TypeKind::Bit
        | TypeKind::Money
        | TypeKind::Char
        | TypeKind::Vector
        | TypeKind::Tsvector
        | TypeKind::Tsquery
        | TypeKind::Varbit => crate::testgen::value(rng, kind),
        TypeKind::Regconfig => Datum::Word(kind, rng.pick(&[3748, 12_356, 12_368, 12_368, 99])),
        TypeKind::Regdictionary => Datum::Word(kind, rng.pick(&[3765, 12_355, 12_367, 12_367, 99])),
        TypeKind::Array(_) => array(rng, kind.element().expect("an array")),
        other => unreachable!("no function takes {other:?}"),
    }
}

/// An array of one dimension, none or two, seldom with a null.
fn array(rng: &mut Rng, element: TypeKind) -> Datum {
    let lens: &[i32] = rng.pick(&[&[], &[1], &[3], &[9], &[1, 2]]);
    let dims: Vec<Dim> = lens.iter().map(|&len| Dim { len, lower: 1 }).collect();
    let each = |_| {
        Ok(match rng.chance(20) {
            true => Datum::Null,
            false => value(element, rng),
        })
    };
    Datum::Array(build::<ExecError>(element, &dims, each).expect("a small array"))
}

fn time(rng: &mut Rng) -> i64 {
    rng.pick(&[
        i64::MAX,
        i64::MIN,
        0,
        -1,
        760_000_000_123_456,
        9_223_371_331_199_999_999,
        -211_813_488_000_000_000,
    ])
}
