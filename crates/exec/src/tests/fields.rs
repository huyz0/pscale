//! `jsonb` documents read with some of their fields only have these as the whole ones do.

use std::sync::Arc;

use crate::batch::Column;
use crate::error::SqlState;
use crate::row::{Block, Fields, encode};
use crate::scalar::json::jsonb_in;
use crate::testgen::{Rng, json};
use crate::types::jsonb::{JsonbRef, Shape};
use crate::types::{Datum, Field, SqlType};

pub(super) fn doc(text: &str) -> Datum {
    jsonb_in(text, None).unwrap()
}

pub(super) fn text(s: &str) -> Datum {
    Datum::Text(s.into())
}

/// The documents of `rows` as a scan with these fields reads them.
fn read(rows: &[Datum], fields: &Fields) -> crate::error::Result<Vec<Datum>> {
    let schema = [Field::new("d", SqlType::JSONB, true)];
    let rows: Vec<Vec<u8>> = rows
        .iter()
        .map(|d| {
            let mut b = Vec::new();
            encode(std::slice::from_ref(d), &schema, &mut b).unwrap();
            b
        })
        .collect();
    let lie: Vec<&[u8]> = rows.iter().map(Vec::as_slice).collect();
    let mut block = Block::new(&schema, &[true]).with_fields(&[Some(Arc::new(fields.clone()))]);
    let mut cols = [Column::with_capacity(SqlType::JSONB, 4).unwrap()];
    block.walk(&lie, |_| true)?;
    block.read(&lie, &mut cols, None, |_| true)?;
    Ok((0..rows.len()).map(|i| cols[0].datum(i)).collect())
}

fn keys(d: &Datum) -> Vec<Vec<u8>> {
    match d {
        Datum::Jsonb(b) if JsonbRef::of(b).shape() == Shape::Object => {
            let d = JsonbRef::of(b);
            (0..d.len()).map(|i| d.key(i).to_vec()).collect()
        }
        _ => vec![],
    }
}

#[test]
fn the_fields_read_are_those_of_the_whole_document() {
    let (mut found, mut left_out) = (0, 0);
    for seed in 0..600 {
        let mut rng = Rng::new(seed);
        let docs: Vec<Datum> = (0..rng.below(50))
            .map(|_| match rng.below(8) {
                0 => Datum::Null,
                // More keys than a search looks at one by one.
                1 => {
                    let many = (0..rng.below(300)).map(|i| format!("\"k{}\":{i}", i * 7));
                    doc(&format!("{{{}}}", many.collect::<Vec<_>>().join(",")))
                }
                _ => doc(&json(&mut rng)),
            })
            .collect();
        let all: Vec<Vec<u8>> = docs.iter().flat_map(keys).collect();
        let names: Vec<Datum> = (0..rng.below(9))
            .map(|_| match rng.below(5) {
                0 => Datum::Null,
                1 => text("not there"),
                2 => doc(r#"{"k7": 1, "k70": {"x": 2}, "": 3}"#),
                _ => match all.len() as u64 {
                    0 => text(""),
                    n => text(std::str::from_utf8(&all[rng.below(n) as usize]).unwrap()),
                },
            })
            .collect();
        let Some(fields) = Fields::new(&names) else {
            panic!("seed {seed}: {names:?}");
        };
        let mut named: Vec<Vec<u8>> = names.iter().flat_map(keys).collect();
        named.extend(names.iter().filter_map(|n| match n {
            Datum::Text(t) => Some(t.as_bytes().to_vec()),
            _ => None,
        }));
        for (whole, got) in docs.iter().zip(read(&docs, &fields).unwrap()) {
            let (Datum::Jsonb(w), Datum::Jsonb(g)) = (whole, &got) else {
                assert_eq!((whole, &got), (&Datum::Null, &Datum::Null), "seed {seed}");
                continue;
            };
            let (w, g) = (JsonbRef::of(w), JsonbRef::checked(g).unwrap());
            assert_eq!(w.shape(), g.shape(), "seed {seed}");
            if w.shape() != Shape::Object {
                assert_eq!(whole, &got, "seed {seed}");
                continue;
            }
            let kept: Vec<_> = keys(whole)
                .into_iter()
                .filter(|k| named.contains(k))
                .collect();
            assert_eq!(keys(&got), kept, "seed {seed}");
            for k in &kept {
                let (a, b) = (w.get(k).unwrap(), g.get(k).unwrap());
                assert_eq!((a.tag, a.bytes), (b.tag, b.bytes), "seed {seed}");
            }
            found += kept.len();
            left_out += w.len() - kept.len();
        }
    }
    assert!(found > 1_000 && left_out > 1_000, "{found} {left_out}");
}

#[test]
fn values_that_name_no_fields_or_too_many() {
    let many = |n: usize| (0..n).map(|i| text(&i.to_string())).collect::<Vec<_>>();
    assert!(Fields::new(&many(16)).is_some());
    assert!(Fields::new(&many(17)).is_none());
    // The same one again is no other.
    assert!(Fields::new(&[many(16), many(16)].concat()).is_some());
    let object = |n: usize| {
        let of = (0..n).map(|i| format!("\"{i}\":0")).collect::<Vec<_>>();
        doc(&format!("{{{}}}", of.join(",")))
    };
    assert!(Fields::new(&[object(16)]).is_some());
    assert!(Fields::new(&[object(17)]).is_none());
    for none in [
        doc("[]"),
        doc("\"a\""),
        Datum::Int4(1),
        Datum::Jsonb([1].into()),
    ] {
        assert_eq!(Fields::new(&[text("a"), none]), None);
    }
}

/// Bytes changed at random are an error, or are read as a document that is one.
#[test]
fn damaged_documents_are_errors() {
    let mut rng = Rng::new(5);
    let fields = Fields::new(&[text("a"), text("b"), text("key")]).unwrap();
    let (mut refused, mut taken) = (0, 0);
    for _ in 0..6_000 {
        let other = format!("[{}, \"{}\"]", json(&mut rng), "é".repeat(40));
        let whole = doc(&format!(
            r#"{{"a": {other}, "b": [1, "x"], "key": 12.5, "y": {other}}}"#
        ));
        let Datum::Jsonb(b) = whole else {
            unreachable!()
        };
        let mut b = b.into_vec();
        for _ in 0..1 + rng.below(2) {
            let at = match rng.chance(4) {
                true => b.len().saturating_sub(1 + rng.below(40) as usize),
                false => rng.below(b.len() as u64) as usize,
            };
            match rng.below(5) {
                0 => b.truncate(at),
                1 => b.insert(at, rng.below(256) as u8),
                _ if at < b.len() => b[at] ^= 1 << rng.below(8),
                _ => {}
            }
            if b.is_empty() {
                break;
            }
        }
        match read(&[Datum::Jsonb(b.into())], &fields) {
            Err(e) => {
                assert_eq!(e.state, SqlState::DataCorrupted);
                refused += 1;
            }
            Ok(got) => {
                let Datum::Jsonb(got) = &got[0] else {
                    panic!("{got:?}")
                };
                assert!(JsonbRef::checked(got).is_some());
                taken += 1;
            }
        }
    }
    assert!(refused > 1_000 && taken > 1_000, "{refused} {taken}");
}

/// Where leaving fields out saves little, the documents behind the first few are read whole, which shows by
/// damage in what is left out.
#[test]
fn documents_are_read_whole_again_where_that_is_faster() {
    let schema = [Field::new("d", SqlType::JSONB, true)];
    let encoded = |d: &Datum| {
        let mut b = Vec::new();
        encode(std::slice::from_ref(d), &schema, &mut b).unwrap();
        b
    };
    let long = "-".repeat(300);
    let cases = [
        (r#"{"a": 1}"#.to_string(), 1, true),
        (format!(r#"{{"a": 1, "b": "{long}"}}"#), 1, false),
        // The same fields left out, but many to look for.
        (format!(r#"{{"a": 1, "b": "{long}"}}"#), 9, true),
        (format!(r#"["a", "{long}"]"#), 1, true),
        ("null".to_string(), 1, true),
    ];
    let bad = {
        let Datum::Jsonb(b) = doc(r#"{"a": 1, "z": "text"}"#) else {
            unreachable!()
        };
        let mut b = b.into_vec();
        let at = b.windows(4).position(|w| w == b"text").unwrap();
        b[at] = 0xff;
        encoded(&Datum::Jsonb(b.into()))
    };
    for (whole, keys, back) in cases {
        let names: Vec<Datum> = (0..keys)
            .map(|i| text(["a", "c", "d", "e", "f", "g", "h", "i", "j"][i]))
            .collect();
        let fields = Arc::new(Fields::new(&names).unwrap());
        let mut block = Block::new(&schema, &[true]).with_fields(&[Some(fields)]);
        let mut cols = [Column::with_capacity(SqlType::JSONB, 4).unwrap()];
        let mut read = |rows: &[&[u8]]| {
            block.walk(rows, |_| true).unwrap();
            block.read(rows, &mut cols, None, |_| true)
        };
        let row = encoded(&doc(&whole));
        read(&vec![&row[..]; 200]).unwrap();
        assert!(read(&[&bad]).is_ok(), "{whole}: too early to tell");
        // Nulls tell nothing.
        read(&vec![&encoded(&Datum::Null)[..]; 400]).unwrap();
        assert!(read(&[&bad]).is_ok(), "{whole}: too early to tell");
        read(&vec![&row[..]; 200]).unwrap();
        assert_eq!(read(&[&bad]).is_err(), back, "{whole}, {keys} keys");
    }
}
