use pscale_exec::row::encode;
use pscale_exec::types::{Datum, SqlType};
use pscale_sql::search::{Method, Options};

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

fn index(metric: Metric) -> SearchIndex {
    SearchIndex {
        id: 12,
        name: "i".into(),
        method: Method::Hnsw,
        metric,
        columns: vec![2],
        options: Options::default(),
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
    let about = write(9, &columns(2), &index(metric)).unwrap();
    let meaning = Definitions.of((5, 12), &about).unwrap();
    let row = v.map(|v| row(v, 2));
    let change = (meaning.read)(KEY, row.as_deref());
    format!("{:?}", change.unwrap())
}

#[test]
fn an_index_gets_the_vectors_that_have_a_place_in_it() {
    let has = |v: [f32; 2]| format!("{:?}", change(KEY, Some(v.to_vec())));
    let none = format!("{:?}", change(KEY, None));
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
    let about = write(9, &columns(2), &index(Metric::L2)).unwrap();
    let range = Definitions.of((5, 12), &about).unwrap().range;
    let key = |table, index| {
        let mut key = Vec::new();
        key::begin(&mut key, 5, table, index);
        key
    };
    assert_eq!((range.start, range.end), (key(9, 0), Some(key(9, 1))));
}

#[test]
fn what_cannot_be_read_is_refused() {
    let about = write(9, &columns(2), &index(Metric::L2)).unwrap();
    let meaning = Definitions.of((5, 12), &about).unwrap();
    // A vector of another length, and a row of another table.
    assert!((meaning.read)(KEY, Some(&row(vector(&[1.0]), 1))).is_err());
    assert!((meaning.read)(KEY, Some(&[1, 0, 0])).is_err());
    let (mut later, mut metric) = (about.to_vec(), about.to_vec());
    (later[0], metric[1]) = (2, 3);
    for bad in [&later[..], &metric, &about[..7], &[]] {
        assert!(Definitions.of((5, 12), bad).is_none(), "{bad:?}");
    }
    // A column of no one length, and one that is no vector.
    assert!(write(9, &columns(-1), &index(Metric::L2)).is_none());
    let of_text = SearchIndex {
        columns: vec![1],
        ..index(Metric::L2)
    };
    assert!(write(9, &columns(2), &of_text).is_none());
}
