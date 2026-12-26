//! Random addresses, bit strings, amounts of money and the other small types.

use super::Rng;
use crate::scalar::bits_made::Writer;
use crate::scalar::net::Net;
use crate::scalar::regs::vector;
use crate::scalar::search;
use crate::types::packed;
use crate::types::record::Shape;
use crate::types::{Datum, TypeKind};

/// Texts of `tsvector`s.
const VECTORS: [&str; 7] = [
    "",
    "a",
    "b",
    "a:1",
    "a:1A",
    "a b:2,3B 'c d'",
    "abcdefghij:7 é",
];
/// Texts of `tsquery`s.
const QUERIES: [&str; 8] = [
    "",
    "a",
    "b",
    "a:*A",
    "!a",
    "a & b",
    "a <-> b",
    "'c d' | (b & !é)",
];

/// A value of `kind`, often one of those at an edge.
pub(super) fn value(rng: &mut Rng, kind: TypeKind) -> Datum {
    match kind {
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
        // Many that differ in how many zeros they end in.
        TypeKind::Bit | TypeKind::Varbit => {
            let mut b = Vec::new();
            let n = rng.pick(&[0usize, 1, 3, 7, 8, 9, 64, 65]);
            let v = rng.pick(&[0i64, -1, 1 << 62, 0x5A5A_5A5A_5A5A_5A5A]);
            let mut w = Writer::new(&mut b);
            w.bits(&v.to_be_bytes(), 0, n);
            w.end();
            Datum::Packed(kind, b.into())
        }
        // Many that are equal but for the sign of a zero, or that one begins with another.
        TypeKind::Vector => {
            let n = rng.pick(&[1usize, 1, 2, 3, 8, 9, 33]);
            let each = (0..n).flat_map(|_| {
                let v: f32 = rng.pick(&[0.0, -0.0, 0.0, 1.0, -1.5, 1e-40, f32::MAX]);
                v.to_le_bytes()
            });
            Datum::Packed(kind, each.collect())
        }
        // Many that are of one length, or equal but for weights and stars.
        TypeKind::Tsvector | TypeKind::Tsquery => {
            let text = match kind {
                TypeKind::Tsvector => rng.pick(&VECTORS),
                _ => rng.pick(&QUERIES),
            };
            let mut b = Vec::new();
            search::read(kind, text, &mut b).expect("a search");
            Datum::Packed(kind, b.into())
        }
        TypeKind::Macaddr => Datum::Word(
            kind,
            rng.pick(&[0, 1, 0x0800_2B01_0203, 3 << 46, (1 << 48) - 1]),
        ),
        TypeKind::Macaddr8 => Datum::Word(
            kind,
            rng.pick(&[0, -1, i64::MIN, i64::MAX, 0x0800_2BFF_FE01_0203]),
        ),
        TypeKind::Money => Datum::Word(
            kind,
            rng.pick(&[0, 1, -5, 100, 123_456_789, -99_999, i64::MIN, i64::MAX]),
        ),
        TypeKind::Char => Datum::Word(kind, rng.pick(&[0, 1, 32, 65, 92, 97, 127, 128, 255])),
        // Of many lengths: the longer `oidvector` is the greater.
        TypeKind::Int2Vector | TypeKind::OidVector => {
            let n = rng.pick(&[0usize, 1, 1, 2, 2, 3, 9]);
            let items = (0..n).map(|_| match kind {
                TypeKind::Int2Vector => Datum::Int2(rng.pick(&[0, 1, 2, 256, -1, i16::MIN])),
                _ => Datum::Oid(rng.pick(&[0, 1, 2, 256, u32::MAX])),
            });
            vector(kind, items.collect()).expect("few numbers")
        }
        k if k.is_oid() => Datum::Word(kind, rng.pick(&[0, 1, 26, 1259, 16_384, u32::MAX]).into()),
        _ => unreachable!("{kind:?} is made elsewhere"),
    }
}

/// A record of an `integer`, a `double precision` and a `text`, some of them null.
pub(super) fn record(rng: &mut Rng) -> Datum {
    const KINDS: [TypeKind; 3] = [TypeKind::Int4, TypeKind::Float8, TypeKind::Text];
    let shape = Shape::new(["f1", "f2", "f3"].into_iter().zip(KINDS));
    let fields = KINDS.map(|kind| {
        let mut b = Vec::new();
        (!rng.chance(5)).then(|| {
            packed::pack(&super::value(rng, kind), &mut b);
            b
        })
    });
    let fields = fields.each_ref().map(Option::as_deref);
    let mut out = Vec::new();
    let done: Result<(), std::convert::Infallible> = shape.write(&fields, |b| {
        out.extend_from_slice(b);
        Ok(())
    });
    done.expect("a record");
    Datum::Packed(TypeKind::Record, out.into())
}
