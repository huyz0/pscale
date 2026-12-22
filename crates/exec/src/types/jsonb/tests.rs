//! What the recorded answers of Postgres do not reach: bytes that are no
//! document, that equal documents hash alike, and that the order is one.

use std::cmp::Ordering;

use super::{Builder, Item, JsonbRef, Shape, Tag, compare, equal, hash};
use crate::error::SqlState;
use crate::func::kernel::{Out, one};
use crate::memory::MemoryBudget;
use crate::scalar::json::{jsonb_in, output};
use crate::testgen::{Rng, json};
use crate::types::{Datum, TypeKind};

fn bytes(text: &str) -> Box<[u8]> {
    match jsonb_in(text, None).unwrap() {
        Datum::Jsonb(b) => b,
        other => panic!("{other:?}"),
    }
}

fn text(b: &[u8]) -> String {
    let mut s = String::new();
    output(b, usize::MAX, &mut s);
    s
}

#[test]
fn what_a_document_prints_as_reads_as_the_same_bytes() {
    let mut rng = Rng::new(1);
    for _ in 0..2_000 {
        let b = bytes(&json(&mut rng));
        assert!(JsonbRef::checked(&b).is_some());
        let shown = text(&b);
        assert_eq!(bytes(&shown), b, "{shown}");
    }
}

#[test]
fn numbers_take_few_bytes() {
    for (n, size) in [
        ("0", 0),
        ("-0", 0),
        ("1", 1),
        ("-1", 1),
        ("127", 1),
        ("128", 2),
        ("-128", 1),
        ("-129", 2),
        ("0.5", 3),
        ("1e300", 7),
        ("-1e-300", 3),
    ] {
        assert_eq!(bytes(n).len(), size + 8, "{n}");
    }
}

#[test]
fn equal_documents_hash_alike_and_the_order_is_total() {
    let mix = |h: u64, v: u64| (h ^ v).wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(29);
    let each = |b: &[u8]| {
        b.iter()
            .fold(b.len() as u64 | 1 << 40, |h, c| mix(h, (*c).into()))
    };
    let mut rng = Rng::new(2);
    let mut all: Vec<Box<[u8]>> = (0..400).map(|_| bytes(&json(&mut rng))).collect();
    let numbers = [
        "1e50", "1.0e50", "1.00e50", "100", "1e2", "1.00e2", "0", "0.00",
    ];
    all.extend(numbers.iter().map(|n| bytes(n)));
    let mut met = 0;
    for a in &all {
        for b in &all {
            let o = compare(a, b);
            assert_eq!(o, compare(b, a).reverse());
            assert_eq!(equal(a, b), o.is_eq());
            if o.is_eq() {
                met += usize::from(a != b);
                assert_eq!(hash(a, mix, each), hash(b, mix, each));
            }
        }
    }
    assert!(met > 10, "{met} pairs are equal and spelled differently");
    all.sort_by(|a, b| compare(a, b));
    for (i, a) in all.iter().enumerate() {
        assert!(all[i..].iter().all(|b| compare(a, b) != Ordering::Greater));
    }
    all.dedup_by(|a, b| equal(a, b));
    let mut hashes = std::collections::BTreeMap::new();
    for b in &all {
        let other = hashes.insert(hash(b, mix, each), text(b));
        assert_eq!(other, None, "hashes as {} does", text(b));
    }
}

/// Bytes changed at random are refused, or are a document that can be read.
#[test]
fn corrupt_bytes_are_refused() {
    let mut rng = Rng::new(3);
    let mut refused = 0;
    for _ in 0..4_000 {
        let mut b = bytes(&json(&mut rng)).into_vec();
        let at = rng.below(b.len() as u64) as usize;
        match rng.below(4) {
            0 => b.truncate(at),
            1 => b.insert(at, rng.below(256) as u8),
            _ => b[at] ^= 1 << rng.below(8),
        }
        match JsonbRef::checked(&b) {
            None => refused += 1,
            Some(_) => {
                text(&b);
                compare(&b, &b);
            }
        }
    }
    assert!(refused > 2_000, "{refused}");
}

/// A container of so many values that are `items`.
fn made(shape: Shape, items: &[Item<'_>]) -> Vec<u8> {
    let (mut data, mut ends) = (Vec::new(), Vec::new());
    for i in items {
        data.extend_from_slice(i.bytes);
        ends.extend(((data.len() as u32) | (i.tag as u32) << super::KIND_SHIFT).to_le_bytes());
    }
    data.extend(ends);
    let pairs = if shape == Shape::Object { 2 } else { 1 };
    data.extend(super::trailer(shape, items.len() / pairs));
    data
}

#[test]
fn each_part_of_a_document_is_checked() {
    let item = |tag, bytes| Item { tag, bytes };
    let ok = |shape, items: &[Item<'_>]| JsonbRef::checked(&made(shape, items)).is_some();
    let (a, b, one) = (Item::string(b"a"), Item::string(b"b"), item(Tag::Int, &[1]));
    assert!(ok(Shape::Object, &[a, b, one, one]));
    for keys in [[b, a], [a, a], [a, one], [Item::NULL, a]] {
        assert!(
            !ok(Shape::Object, &[keys[0], keys[1], one, one]),
            "{keys:?}"
        );
    }
    let array = made(Shape::Array, &[one]);
    let scalar = made(Shape::Scalar, &[one]);
    assert!(ok(Shape::Array, &[item(Tag::Container, &array)]));
    assert!(!ok(Shape::Array, &[item(Tag::Container, &scalar)]));
    assert!(!ok(Shape::Scalar, &[item(Tag::Container, &array)]));
    assert!(!ok(Shape::Scalar, &[one, one]));
    let long = [1; 17];
    for bad in [
        item(Tag::Null, b"x"),
        item(Tag::True, b"x"),
        item(Tag::String, b"\xff"),
        item(Tag::Int, &long),
        item(Tag::Decimal, &[1]),
        item(Tag::Decimal, &[0xff, 0xff, 1]),
        item(Tag::Big, &[0; 5]),
        item(Tag::Big, &[0; 6]),
        item(Tag::Big, b"\0\0\0\0\0\0-"),
        item(Tag::Big, b"\0\0\0\0\0\x0010"),
        item(Tag::Big, b"\0\0\0\0\0\x0001"),
        item(Tag::Big, b"\0\0\0\0\0\x001x1"),
        item(Tag::Big, b"\0\0\xff\xff\xff\xff1"),
        item(Tag::Big, b"\xff\xff\0\0\0\x001"),
    ] {
        assert!(!ok(Shape::Array, &[bad]), "{bad:?}");
    }
    let min = i128::MIN.to_le_bytes();
    assert!(!ok(Shape::Array, &[item(Tag::Int, &min)]));
    assert!(ok(Shape::Array, &[item(Tag::Big, b"\x01\0\x02\0\0\0-12")]));
    assert!(JsonbRef::checked(&[]).is_none());
    assert!(JsonbRef::checked(&[0; 4]).is_none());
}

#[test]
fn containers_nested_deeper_than_can_be_written_are_corrupt() {
    let mut b = made(Shape::Array, &[]);
    for depth in 1..=super::MAX_DEPTH + 1 {
        let ok = JsonbRef::checked(&b).is_some();
        if depth % 1000 <= 1 {
            assert_eq!(ok, depth <= super::MAX_DEPTH, "{depth}");
        }
        let inner = Item {
            tag: Tag::Container,
            bytes: &b,
        };
        b = made(Shape::Array, &[inner]);
    }
}

/// What is noted counts against the query's memory, and a builder that ran
/// out makes the next document as if nothing had been.
#[test]
fn a_builder_stays_within_its_budget() {
    let budget = MemoryBudget::new(1 << 20);
    let mut builder = Builder::new(Some(&budget));
    builder.begin(Shape::Array).unwrap();
    let full = (0..1_000_000).find_map(|_| builder.item(Item::NULL).err());
    assert_eq!(full.unwrap().state, SqlState::OutOfMemory);
    builder.clear();
    builder.begin(Shape::Array).unwrap();
    let full = (0..1_000_000).find_map(|_| builder.copy(Item::string(&[b'a'; 99])).err());
    assert_eq!(full.unwrap().state, SqlState::OutOfMemory);
    builder.clear();
    builder.item(Item::bool(true)).unwrap();
    let made = one(TypeKind::Jsonb, None, |out| builder.finish(out)).unwrap();
    assert_eq!(made, Datum::Jsonb(bytes("true")));
    let mut out = Out::new(None);
    builder.finish(&mut out).unwrap();
    assert_eq!(out.len(), 0, "nothing was noted");
}

#[test]
fn a_string_or_container_past_the_limit_is_refused() {
    let long = vec![b'a'; super::MAX_BYTES + 1];
    let mut builder = Builder::new(None);
    let e = builder.item(Item::string(&long)).unwrap_err();
    assert_eq!(e.state, SqlState::ProgramLimitExceeded);
    assert_eq!(&*e.message, "string too long to represent as jsonb string");
    let half = Item::string(&long[..super::MAX_BYTES / 2 + 1]);
    for (shape, name) in [(Shape::Array, "array"), (Shape::Object, "object")] {
        builder.clear();
        builder.begin(shape).unwrap();
        builder.item(half).unwrap();
        builder.item(half).unwrap();
        builder.end();
        let e = builder.finish(&mut Out::new(None)).unwrap_err();
        let what =
            format!("total size of jsonb {name} elements exceeds the maximum of 268435455 bytes");
        assert_eq!(&*e.message, what);
    }
}
