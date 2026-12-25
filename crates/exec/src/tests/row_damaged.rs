//! Values of a packed kind whose bytes are none.

use super::row::columns;
use crate::error::{ExecError, SqlState};
use crate::row::{Block, decode_into, encode};
use crate::types::array::{Dim, build};
use crate::types::{Datum, Field, SqlType, TypeKind};

/// Alone and in an array: bits past the width, bits of the host in a network, a family there is
/// not, too few bytes, a number past 48 bits, and lexemes that are not there.
#[test]
fn a_damaged_packed_value_is_an_error() {
    let net = |k, b: &[u8]| Datum::Packed(k, b.into());
    let bad = [
        net(TypeKind::Cidr, &[2, 10, 0, 0, 0, 255]),
        net(TypeKind::Inet, &[2, 10, 0, 0, 0, 33]),
        net(TypeKind::Cidr, &[2, 10, 0, 0, 0, 8, 0, 0, 0, 1]),
        net(TypeKind::Inet, &[4, 10, 0, 0, 0, 8]),
        net(TypeKind::Inet, &[2, 10, 0, 0]),
        net(TypeKind::Inet, &[2, 10, 0, 0, 0, 8, 0, 0, 1]),
        net(TypeKind::Inet, &[]),
        Datum::Word(TypeKind::Macaddr, 1 << 48),
        Datum::Word(TypeKind::Macaddr, -1),
        net(TypeKind::Bit, &[0b1010_0000, 6]),
        net(TypeKind::Varbit, &[128, 8]),
        net(TypeKind::Varbit, &[]),
        net(TypeKind::Vector, &[0; 6]),
        net(TypeKind::Vector, &[]),
        net(TypeKind::Tsvector, &[1, 0, 0, 0]),
        net(TypeKind::Tsquery, &[1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0]),
    ];
    let good = [
        net(TypeKind::Inet, &[2, 10, 0, 0, 0, 8, 0, 0, 0, 1]),
        Datum::Word(TypeKind::Macaddr, (1 << 48) - 1),
        Datum::Word(TypeKind::Macaddr8, -1),
        net(TypeKind::Bit, &[0b1010_0000, 5]),
        net(TypeKind::Varbit, &[0]),
        net(TypeKind::Vector, &[0; 8]),
        net(TypeKind::Tsvector, &[1, 0, 0, 0, 2, 0, 0, 0, b'a']),
        net(
            TypeKind::Tsquery,
            &[1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, b'a'],
        ),
    ];
    let one = Dim { len: 1, lower: 1 };
    let bad = bad.iter().zip([false; 16]);
    for (d, whole) in bad.chain(good.iter().zip([true; 8])) {
        let kind = d.kind().unwrap();
        let array = build::<ExecError>(kind, &[one], |_| Ok(d.clone())).unwrap();
        let of = SqlType::of(kind.array().unwrap());
        for (d, ty) in [(d.clone(), SqlType::of(kind)), (Datum::Array(array), of)] {
            // The column after it is not looked at with it.
            let schema = [
                Field::new("a", ty, true),
                Field::new("b", SqlType::INT4, true),
            ];
            let mut b = Vec::new();
            encode(&[d.clone(), Datum::Int4(-1)], &schema, &mut b).unwrap();
            let got = decode_into(&b, &schema, &[true; 2], &mut columns(&schema));
            let state = got.map_err(|e| e.state);
            assert_eq!(state.is_ok(), whole, "{d:?}");
            assert!(whole || state == Err(SqlState::DataCorrupted), "{d:?}");
            // So too in a column, beside a null.
            let mut null = Vec::new();
            encode(&[Datum::Null, Datum::Int4(1)], &schema, &mut null).unwrap();
            for rows in [&[&b[..]][..], &[&null, &b]] {
                let mut block = Block::new(&schema, &[true; 2]);
                block.walk(rows, |_| true).unwrap();
                let got = block.read(rows, &mut columns(&schema), None, |_| true);
                assert_eq!(got.map_err(|e| e.state), state, "{d:?}");
            }
        }
    }
}
