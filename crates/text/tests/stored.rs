//! Bytes that came from a file are looked at before they count as a value.

use pscale_text::parser::Unwatched;
use pscale_text::query::{self, Query};
use pscale_text::vector::{self, Vector};
use pscale_text::{rank, search};

const VECTORS: [&str; 5] = [
    "",
    "zebra",
    "a:1A,2 b:3 cat:4,5B dog",
    "abcdefghi:7 'é x':8C z",
    "one two three:16383",
];

const QUERIES: [&str; 5] = [
    "a",
    "!a",
    "a & !(b | c:*A) <3> dog",
    "!!(a <-> b) | é",
    "(a & b) & (c & (d | e))",
];

/// What can be asked of a vector and a query.
fn use_both(v: Vector<'_>, q: Query<'_>) {
    let mut out = vec![];
    vector::print(v, &mut out);
    vector::send(v, &mut out);
    query::print(q, &mut out);
    query::print_tree(q, &mut out);
    query::send(q, &mut out);
    query::key(q, &mut out);
    vector::change::strip(v, &mut out);
    let _ = vector::change::join(v, v, &mut out);
    let _ = (v.compare(v), query::compare(q, q), query::contains(q, q));
    let Ok(_) = search::finds(v, q, Unwatched);
    let Ok(_) = rank::rank(rank::WEIGHTS, v, q, 0, Unwatched);
    let Ok(_) = rank::rank_covers(rank::WEIGHTS, v, q, 0, Unwatched);
}

/// The bytes, then with each cut there is and with each byte another.
fn spoiled(bytes: &[u8]) -> impl Iterator<Item = Vec<u8>> + '_ {
    let cut = (0..bytes.len()).map(|n| bytes[..n].to_vec());
    let other = (0..bytes.len()).flat_map(move |n| {
        [1, 2, 4, 16, 128, 255].map(|flip| {
            let mut bytes = bytes.to_vec();
            bytes[n] ^= flip;
            bytes
        })
    });
    cut.chain(other)
}

#[test]
fn stored_vectors_are_checked() {
    let mut q = vec![];
    query::read("a & (dog | cat:B) <2> one:*", &mut q).unwrap();
    let mut refused = 0;
    for text in VECTORS {
        let mut bytes = vec![];
        vector::read(text, &mut bytes).unwrap();
        assert!(Vector::checked(&bytes).is_some(), "{text}");
        for bytes in spoiled(&bytes) {
            match Vector::checked(&bytes) {
                Some(v) => use_both(v, Query::new(&q)),
                None => refused += 1,
            }
        }
    }
    assert!(refused > 100, "{refused}");
    // One lexeme of three bytes, of which two are there.
    let bytes = [&1u32.to_le_bytes()[..], &(3u32 << 1).to_le_bytes(), b"ab"].concat();
    assert!(Vector::checked(&bytes).is_none());
    assert!(Vector::checked(&[bytes, b"c".into()].concat()).is_some());
}

#[test]
fn stored_queries_are_checked() {
    let mut v = vec![];
    vector::read(VECTORS[2], &mut v).unwrap();
    let mut refused = 0;
    for text in QUERIES {
        let mut bytes = vec![];
        query::read(text, &mut bytes).unwrap();
        assert!(Query::checked(&bytes).is_some(), "{text}");
        for bytes in spoiled(&bytes) {
            match Query::checked(&bytes) {
                Some(q) => use_both(Vector::new(&v), q),
                None => refused += 1,
            }
        }
    }
    assert!(refused > 100, "{refused}");
    // Items of eight bytes: what it is, flags, the length of a word, and where it is.
    let of = |items: &[[u8; 8]], text: &[u8]| {
        let count = (items.len() as u32).to_le_bytes();
        let bytes = [&count, items.as_flattened(), text].concat();
        Query::checked(&bytes).is_some()
    };
    let (word, not) = ([0, 0, 2, 0, 0, 0, 0, 0], [1, 0, 0, 0, 0, 0, 0, 0]);
    assert!(of(&[word], "é".as_bytes()) && !of(&[word], b"\xc3a"));
    assert!(of(&[not, word], b"ab") && !of(&[not], b"") && !of(&[word, word], b"ab"));
    assert!(Query::checked(&[0; 4]).is_some_and(Query::is_empty));
}
