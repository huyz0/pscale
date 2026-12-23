use super::*;
use crate::error::SqlState;

/// The most elements an array may have, and the most bytes, and no more.
#[test]
fn an_array_is_no_longer_than_any_may_be() {
    let out = Vec::new();
    let mut w = ArrayWriter::new(TypeKind::Int4, None);
    w.start(&out);
    w.fixed(MAX_ITEMS, &out).unwrap();
    let e = w.fixed(1, &out).unwrap_err();
    assert_eq!(e.state, SqlState::ProgramLimitExceeded);
    assert_eq!(e.message, too_large(MAX_ITEMS).message);
    // Zeroed pages that are never touched.
    let long = vec![0; MAX_BYTES + 1];
    let mut w = ArrayWriter::new(TypeKind::Int4, None);
    w.start(&Vec::new());
    w.fixed(1, &long[..MAX_BYTES]).unwrap();
    let e = w.fixed(1, &long).unwrap_err();
    assert_eq!(e.state, SqlState::ProgramLimitExceeded);
    assert_eq!(e.message, too_large(MAX_BYTES).message);
}

/// What the writer keeps beside its buffer, and what it adds to that past the
/// room it found, fit in the budget or fail.
#[test]
fn what_an_array_takes_is_in_the_budget() {
    // Where a text ends is four bytes; the buffer had the room it needs.
    let budget = MemoryBudget::new(1 << 20);
    let mut w = ArrayWriter::new(TypeKind::Text, Some(&budget));
    let mut out = Vec::with_capacity(64);
    w.start(&out);
    let fits = (0..1 << 20).find(|_| w.item(&out).is_err()).unwrap();
    assert_eq!(fits, (1 << 18) - 1);
    drop(w);
    assert_eq!(budget.used(), 0);

    // A null is a bit, and nothing beside it where elements have a length.
    let mut w = ArrayWriter::new(TypeKind::Bool, Some(&budget));
    w.start(&out);
    for _ in 0..1000 {
        w.null(&mut out).unwrap();
    }
    assert_eq!((w.nulls.len(), w.tail(1)), (125, 125 + 8 + TAIL));

    // Elements that grow the buffer.
    let mut w = ArrayWriter::new(TypeKind::Int8, Some(&budget));
    let mut out = Vec::new();
    w.start(&out);
    let refused = |n| {
        out.extend_from_slice(&[0; 8]);
        w.fixed(1, &out).err().map(|e| (e, n))
    };
    let (e, n) = (1..1 << 20).find_map(refused).unwrap();
    assert_eq!((e.state, n), (SqlState::OutOfMemory, (1 << 17)));
}

/// The bytes that follow the elements are as many as were said.
#[test]
fn the_tail_is_as_long_as_was_said() {
    for (kind, items) in [
        (TypeKind::Text, 0),
        (TypeKind::Text, 1),
        (TypeKind::Text, 9),
        (TypeKind::Int4, 8),
        (TypeKind::Int4, 17),
    ] {
        for nulls in [false, true] {
            for ndim in 1..3 {
                let mut out = Vec::new();
                let mut w = ArrayWriter::new(kind, None);
                w.start(&out);
                for i in 0..items {
                    let one = [1; 4];
                    w.push((!nulls || i > 0).then_some(&one[..]), &mut out)
                        .unwrap();
                }
                let (said, before) = (w.tail(ndim), out.len());
                let dim = Dim { len: 1, lower: 1 };
                let mut dims = vec![dim; ndim];
                dims[0].len = items;
                w.finish(&dims, &mut out);
                let took = out.len() - before;
                assert!(took <= said, "{kind:?} {items} {nulls} {ndim}");
                if nulls && items > 0 {
                    assert_eq!(took, said, "{kind:?} {items} {ndim}");
                }
            }
        }
    }
}

/// An element that is no value of its type is told, whatever the array around it.
#[test]
fn an_element_that_is_no_value_is_corrupt() {
    let array = |kind: TypeKind, items: &[&[u8]]| {
        let mut out = Vec::new();
        let mut w = ArrayWriter::new(kind, None);
        w.start(&out);
        for b in items {
            w.push(Some(b), &mut out).unwrap();
        }
        w.null(&mut out).unwrap();
        let len = items.len() as i32 + 1;
        w.finish(&[Dim { len, lower: 1 }], &mut out);
        out
    };
    let not_utf8 = b"\xC3(".as_slice();
    for (kind, good, bad) in [
        (TypeKind::Bool, [1].as_slice(), [2].as_slice()),
        (TypeKind::Text, b"a", not_utf8),
        (TypeKind::Varchar, b"a", not_utf8),
        (TypeKind::Bpchar, b"a", not_utf8),
        (TypeKind::Json, b"1", not_utf8),
        (TypeKind::Jsonb, b"\0\0\0\x20", b"\xFF"),
    ] {
        if kind != TypeKind::Jsonb {
            let a = array(kind, &[good, good]);
            assert!(ArrayRef::checked(&a, kind).is_some(), "{kind:?}");
        }
        let a = array(kind, &[good, bad]);
        assert!(ArrayRef::checked(&a, kind).is_none(), "{kind:?}");
    }
    // Any bytes are a `bytea`.
    let a = array(TypeKind::Bytea, &[not_utf8]);
    assert!(ArrayRef::checked(&a, TypeKind::Bytea).is_some());
}
