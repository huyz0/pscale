use std::ops::Bound;

use pscale_exec::expr::Expr;
use pscale_exec::row::encode;
use pscale_exec::row::{Lacked, Short};
use pscale_exec::scalar::eval::{Env, eval_row};
use pscale_exec::scalar::search::{Configuration, Language, config_oid};
use pscale_exec::scalar::vector::Vector;
use pscale_exec::types::{Datum, Field, SqlType, TypeKind};
use pscale_search::columns::{Kind, NONE, Value};
use pscale_search::ranked as ranking;
use pscale_search::vectors::{Change, change};
use pscale_search::words::{self, Words};
use pscale_sql::search::{Method, Metric, Options};

use super::*;

const KEY: &[u8] = b"a row";

fn columns(dims: i32) -> Vec<Field> {
    let vector = SqlType {
        typmod: dims,
        ..SqlType::of(TypeKind::Vector)
    };
    vec![
        Field::new("id", SqlType::of(TypeKind::Int4), false),
        Field::new("word", SqlType::of(TypeKind::Text), true),
        Field::new("v", vector, true),
        Field::new("after", SqlType::of(TypeKind::Text), true),
    ]
}

/// A table of these whose rows are stored under `heap`.
fn table(dims: i32, heap: u32) -> TableRef {
    TableRef {
        id: 9,
        name: "t".into(),
        columns: columns(dims),
        primary_key: vec![0],
        short: None,
        scan: 0,
        heap,
        alias: None,
    }
}

/// A table with these columns.
fn of_columns(columns: &[Field]) -> TableRef {
    TableRef {
        columns: columns.to_vec(),
        ..table(2, 0)
    }
}

fn index(metric: Metric) -> SearchIndex {
    SearchIndex {
        id: 12,
        name: "i".into(),
        method: Method::Hnsw,
        holds: Holds::Vector(metric),
        columns: vec![2],
        options: Options::default(),
        moved: 0,
    }
}

fn vector(elements: &[f32]) -> Datum {
    let bytes: Vec<u8> = elements.iter().flat_map(|e| e.to_le_bytes()).collect();
    Vector::of(&bytes).datum()
}

fn row(v: Datum, dims: i32) -> Vec<u8> {
    let mut out = Vec::new();
    let text = |s: &str| Datum::Text(s.into());
    let row = [Datum::Int4(1), text("word"), v, text("after")];
    encode(&row, &columns(dims), &mut out).unwrap();
    out
}

/// What becomes of the row in the index, for one that has `v` or is gone.
fn read(metric: Metric, v: Option<Datum>) -> String {
    let about = write(&table(2, 0), &index(metric)).unwrap();
    let meaning = Definitions.of((5, 12), &about).unwrap();
    let row = v.map(|v| row(v, 2));
    let change = (meaning.read)(KEY, row.as_deref());
    format!("{:?}", change.unwrap())
}

#[test]
fn an_index_gets_the_vectors_that_have_a_place_in_it() {
    let has = |v: [f32; 2]| format!("{:?}", change(KEY, Some(v.to_vec()), NONE));
    let none = format!("{:?}", change(KEY, None, NONE));
    for metric in [Metric::L2, Metric::InnerProduct, Metric::Cosine] {
        let cosine = metric == Metric::Cosine;
        let want = if cosine { [0.6, 0.8] } else { [3.0, 4.0] };
        assert_eq!(read(metric, Some(vector(&[3.0, 4.0]))), has(want));
        let zero = read(metric, Some(vector(&[0.0, -0.0])));
        assert_eq!(
            zero,
            if cosine {
                none.clone()
            } else {
                has([0.0, -0.0])
            }
        );
        assert_eq!(read(metric, Some(Datum::Null)), none);
        assert_eq!(read(metric, None), none);
    }
}

#[test]
fn it_is_over_the_rows_of_its_table() {
    let key = |table, index| {
        let mut key = Vec::new();
        key::begin(&mut key, 5, table, index);
        key
    };
    for heap in [0, 77] {
        let about = write(&table(2, heap), &index(Metric::L2)).unwrap();
        let meaning = Definitions.of((5, 12), &about).unwrap();
        let range = meaning.range;
        // The key of the prefix alone is a mark, and no row.
        assert!(range.start > key(9, heap));
        assert_eq!(key::all(&key(9, heap)).0, Bound::Included(range.start));
        assert_eq!(range.end, Some(key(9, heap + 1)));
        let v = (meaning.read)(KEY, Some(&row(vector(&[3.0, 4.0]), 2))).unwrap();
        assert_eq!(
            format!("{v:?}"),
            format!("{:?}", change(KEY, Some(vec![3.0, 4.0]), NONE))
        );
    }
}

#[test]
fn what_cannot_be_read_is_refused() {
    let about = write(&table(2, 0), &index(Metric::L2)).unwrap();
    let meaning = Definitions.of((5, 12), &about).unwrap();
    // A vector of another length, and what is no row.
    assert!((meaning.read)(KEY, Some(&row(vector(&[1.0]), 1))).is_err());
    assert!((meaning.read)(KEY, Some(&[3, 0])).is_err());
    let (mut later, mut metric) = (about.to_vec(), about.to_vec());
    (later[0], metric[1]) = (3, 3);
    for bad in [&later[..], &metric, &about[..7], &[]] {
        assert!(Definitions.of((5, 12), bad).is_none(), "{bad:?}");
    }
    // A column of no one length, and one that is no vector.
    assert!(write(&table(-1, 0), &index(Metric::L2)).is_none());
    let of_text = SearchIndex {
        columns: vec![1],
        ..index(Metric::L2)
    };
    assert!(write(&table(2, 0), &of_text).is_none());
}

fn english() -> Option<u32> {
    Some(config_oid(Configuration::Of(Language::English)))
}

/// A table with one column of that type, and one before it.
fn with_text(kind: TypeKind) -> Vec<Field> {
    let id = Field::new("id", SqlType::of(TypeKind::Int4), false);
    vec![id, Field::new("d", SqlType::of(kind), true)]
}

fn over_text(config: Option<u32>) -> SearchIndex {
    SearchIndex {
        method: Method::Gin,
        holds: Holds::Lexemes(config),
        columns: vec![1],
        ..index(Metric::L2)
    }
}

/// What becomes of a row with `d` in an index over its lexemes.
fn words_of(kind: TypeKind, config: Option<u32>, d: Option<&Datum>) -> Change {
    let columns = with_text(kind);
    let about = write(&of_columns(&columns), &over_text(config)).unwrap();
    let meaning = Definitions.of((5, 12), &about).unwrap();
    let row = d.map(|d| {
        let mut out = Vec::new();
        encode(&[Datum::Int4(1), d.clone()], &columns, &mut out).unwrap();
        out
    });
    (meaning.read)(KEY, row.as_deref()).unwrap()
}

fn of(kind: TypeKind, text: &str) -> Datum {
    let ty = SqlType::of(TypeKind::Text);
    let text = Datum::Text(text.into());
    let cast = Expr::Cast {
        arg: Box::new(Expr::Literal { value: text, ty }),
        to: SqlType::of(kind),
    };
    eval_row(&cast, &[], &Env::default()).unwrap()
}

fn has(words: &[&str]) -> String {
    let words = words.iter().map(|w| w.as_bytes()).collect();
    format!("{:?}", words::change(KEY, Some(Words::Of(words)), NONE))
}

#[test]
fn an_index_gets_the_lexemes_of_a_text() {
    let text = |s: &str| Datum::Text(s.into());
    let read = |kind, config, d: &Datum| format!("{:?}", words_of(kind, config, Some(d)));
    for kind in [TypeKind::Text, TypeKind::Varchar, TypeKind::Bpchar] {
        let cats = of(kind, "The cats, and THE dog");
        assert_eq!(read(kind, english(), &cats), has(&["cat", "dog"]));
        let all = has(&["the", "cats", "and", "dog"]);
        assert_eq!(
            read(kind, Some(config_oid(Configuration::Simple)), &cats),
            all
        );
    }
    let vector = of(TypeKind::Tsvector, "cat:3A the 'a b'");
    assert_eq!(
        read(TypeKind::Tsvector, None, &vector),
        has(&["the", "cat", "a b"])
    );
    for kind in [TypeKind::Json, TypeKind::Jsonb] {
        let document = of(kind, r#"{"key": ["cats", 1, {"a": "a dog"}]}"#);
        assert_eq!(read(kind, english(), &document), has(&["cat", "dog"]));
    }
    // One without words is found by no search.
    let none = format!("{:?}", Change::delete(KEY));
    for d in [Datum::Null, text(""), text("the")] {
        assert_eq!(read(TypeKind::Text, english(), &d), none);
    }
    let gone = words_of(TypeKind::Text, english(), None);
    assert_eq!(format!("{gone:?}"), none);
}

/// Whoever reads the row gets the error.
#[test]
fn a_text_with_more_words_than_a_vector_has_is_found_by_every_search() {
    let long: String = (0..200_000).map(|n| format!("w{n} ")).collect();
    let unknown = format!("{:?}", words::change(KEY, Some(Words::Unknown), NONE));
    let read = |d: &str| {
        let d = Datum::Text(d.into());
        format!("{:?}", words_of(TypeKind::Text, english(), Some(&d)))
    };
    assert_eq!(read(&long), unknown);
    // It leaves nothing to the next.
    assert_eq!(read("cats"), has(&["cat"]));
}

#[test]
fn an_index_over_no_lexemes_is_refused() {
    let written = |kind, config| write(&of_columns(&with_text(kind)), &over_text(config));
    for (kind, config) in [
        (TypeKind::Text, None),
        (TypeKind::Tsvector, english()),
        (TypeKind::Text, Some(1)),
        (TypeKind::Int4, english()),
    ] {
        assert!(written(kind, config).is_none(), "{kind:?} {config:?}");
    }
    let about = written(TypeKind::Text, english()).unwrap();
    let mut kind = about.to_vec();
    kind[1] = 4;
    for bad in [&kind[..], &about[..6], &about[..9]] {
        assert!(Definitions.of((5, 12), bad).is_none(), "{bad:?}");
    }
    // A vector that says it is longer than it is.
    let columns = with_text(TypeKind::Tsvector);
    let about = write(&of_columns(&columns), &over_text(None)).unwrap();
    let meaning = Definitions.of((5, 12), &about).unwrap();
    let mut row = Vec::new();
    let vector = of(TypeKind::Tsvector, "cat");
    encode(&[Datum::Int4(1), vector], &columns, &mut row).unwrap();
    let at = row.len() - 7;
    row[at] = 0xff;
    assert!((meaning.read)(KEY, Some(&row)).is_err());
}

#[test]
fn a_row_from_before_the_column_was_added_has_the_words_of_its_default() {
    let columns = with_text(TypeKind::Text);
    let value = |d: Datum| {
        let mut out = Vec::new();
        encode(&[d], &columns[1..], &mut out).unwrap();
        Lacked::of(&out).unwrap()
    };
    let mut old = Vec::new();
    encode(&[Datum::Int4(1)], &columns[..1], &mut old).unwrap();
    let of_default = |n: usize| {
        let value = value(of(TypeKind::Text, &"x".repeat(n)));
        let table = TableRef {
            short: Some(Arc::new(Short::new(1, vec![value]).unwrap())),
            ..of_columns(&columns)
        };
        write(&table, &over_text(english())).is_some()
    };
    assert_eq!([4096, 4097].map(of_default), [true, false]);
    let none = format!("{:?}", Change::delete(KEY));
    for (heap, lacked, want) in [
        (
            0,
            value(of(TypeKind::Text, "two cats")),
            has(&["two", "cat"]),
        ),
        (
            7,
            value(of(TypeKind::Text, "two cats")),
            has(&["two", "cat"]),
        ),
        (0, value(of(TypeKind::Text, "")), none.clone()),
        (0, value(Datum::Null), none.clone()),
        (0, Lacked::None, none),
    ] {
        let table = TableRef {
            short: Some(Arc::new(Short::new(1, vec![lacked]).unwrap())),
            heap,
            ..of_columns(&columns)
        };
        let about = write(&table, &over_text(english())).unwrap();
        let meaning = Definitions.of((5, 12), &about).unwrap();
        assert_eq!(meaning.range, rows_of(5, (9, heap)));
        let change = (meaning.read)(KEY, Some(&old)).unwrap();
        assert_eq!(format!("{change:?}"), want);
        // One that has the column has its own.
        let mut new = Vec::new();
        encode(
            &[Datum::Int4(1), of(TypeKind::Text, "dogs")],
            &columns,
            &mut new,
        )
        .unwrap();
        let change = (meaning.read)(KEY, Some(&new)).unwrap();
        assert_eq!(format!("{change:?}"), has(&["dog"]));
        if about[0] == lexemes::FORM {
            continue;
        }
        // Every part is there or it is refused.
        for end in 0..about.len() - 1 {
            assert!(Definitions.of((5, 12), &about[..end]).is_none(), "{end}");
        }
    }
}

#[test]
fn an_index_gets_the_columns_that_it_includes() {
    let columns = columns(2);
    let text = |s: &str| Datum::Text(s.into());
    let encoded = |v: Datum, word: Datum| {
        let mut out = Vec::new();
        encode(&[Datum::Int4(5), word, v, text("cats")], &columns, &mut out).unwrap();
        out
    };
    let kinds = [Kind::Equal, Kind::Ordered];
    let beside = [Value::Bytes(b"tag"), Value::Number(5)];
    let of = |holds, column| SearchIndex {
        holds,
        columns: vec![column, 1, 0],
        ..index(Metric::L2)
    };
    let row = encoded(vector(&[3.0, 4.0]), text("tag"));
    let without = encoded(Datum::Null, text("tag"));
    let words = |w| words::change(KEY, Some(Words::Of(w)), (&kinds, &beside));
    let ranked = |d| ranking::change(KEY, Configuration::Simple, d, (&kinds, &beside));
    let simple = config_oid(Configuration::Simple);
    let vectors = of(Holds::Vector(Metric::L2), 2);
    let near = |v: Option<Vec<f32>>| change(KEY, v, (&kinds, &beside));
    let kept = [
        (vectors, near(Some(vec![3.0, 4.0]))),
        (of(Holds::Lexemes(Some(simple)), 3), words(vec![b"cats"])),
        (of(Holds::Ranked(simple), 3), ranked(Some("cats"))),
    ];
    for (heap, (index, want)) in [0, 7]
        .iter()
        .flat_map(|h| kept.iter().map(move |k| (*h, k)))
    {
        let about = write(&table(2, heap), index).unwrap();
        let meaning = Definitions.of((5, 12), &about).unwrap();
        assert_eq!(meaning.range, rows_of(5, (9, heap)));
        let read = |row| format!("{:?}", (meaning.read)(KEY, row).unwrap());
        assert_eq!(read(Some(&row)), format!("{want:?}"));
        // Only a row that is gone is not there.
        assert_eq!(read(None), format!("{:?}", Change::delete(KEY)));
        if let Holds::Vector(_) = index.holds {
            assert_eq!(read(Some(&without)), format!("{:?}", near(None)));
        }
        assert!((meaning.read)(KEY, Some(&row[..4])).is_err());
        for end in 0..about.len() - 3 {
            assert!(Definitions.of((5, 12), &about[..end]).is_none(), "{end}");
        }
    }
    // One that says nothing in the column has its other columns.
    let columns = with_text(TypeKind::Text);
    let index = SearchIndex {
        columns: vec![1, 0],
        ..over_text(Some(simple))
    };
    let about = write(&of_columns(&columns), &index).unwrap();
    let meaning = Definitions.of((5, 12), &about).unwrap();
    let mut row = Vec::new();
    encode(&[Datum::Int4(5), Datum::Null], &columns, &mut row).unwrap();
    let beside = (&[Kind::Ordered][..], &[Value::Number(5)][..]);
    let want = words::change(KEY, Some(Words::Of(Vec::new())), beside);
    let got = (meaning.read)(KEY, Some(&row)).unwrap();
    assert_eq!(format!("{got:?}"), format!("{want:?}"));
}
