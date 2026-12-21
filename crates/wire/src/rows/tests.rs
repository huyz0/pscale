//! The encoder against a naive formatter (property) and against Postgres 17's
//! text output for edge values (written from `psql` output, not computed here).

use proptest::prelude::*;

use super::*;

/// Decodes `DataRow`s back into fields, so assertions read as values.
fn rows(mut b: &[u8]) -> Vec<Vec<Option<Vec<u8>>>> {
    let mut out = Vec::new();
    while !b.is_empty() {
        assert_eq!(b[0], b'D');
        let len = u32::from_be_bytes(b[1..5].try_into().unwrap()) as usize;
        let body = &b[5..1 + len];
        let n = i16::from_be_bytes([body[0], body[1]]) as usize;
        let mut p = &body[2..];
        let mut row = Vec::new();
        for _ in 0..n {
            let l = i32::from_be_bytes(p[..4].try_into().unwrap());
            p = &p[4..];
            if l < 0 {
                row.push(None);
            } else {
                row.push(Some(p[..l as usize].to_vec()));
                p = &p[l as usize..];
            }
        }
        assert!(p.is_empty(), "DataRow length covers its fields exactly");
        out.push(row);
        b = &b[1 + len..];
    }
    out
}

fn text(v: &[Option<Vec<u8>>]) -> Vec<Option<String>> {
    v.iter()
        .map(|f| f.as_ref().map(|b| String::from_utf8(b.clone()).unwrap()))
        .collect()
}

#[test]
fn integer_and_bool_text_match_postgres() {
    // psql -At -c "select x::int8 from unnest(array[0,-1,9,10,99,100,-9223372036854775808,9223372036854775807]) x"
    let i64s = [0i64, -1, 9, 10, 99, 100, i64::MIN, i64::MAX];
    let want = [
        "0",
        "-1",
        "9",
        "10",
        "99",
        "100",
        "-9223372036854775808",
        "9223372036854775807",
    ];
    let i32s = [i32::MIN, i32::MAX, -10, 7, 0, 1, 2, 3];
    let want32 = ["-2147483648", "2147483647", "-10", "7", "0", "1", "2", "3"];
    let i16s = [i16::MIN, i16::MAX, 0, -5, 1, 2, 3, 4];
    let want16 = ["-32768", "32767", "0", "-5", "1", "2", "3", "4"];
    let bools = [0b0101_0101u8];
    let cols = [
        Column {
            values: Values::Int64(&i64s),
            validity: None,
        },
        Column {
            values: Values::Int32(&i32s),
            validity: None,
        },
        Column {
            values: Values::Int16(&i16s),
            validity: None,
        },
        Column {
            values: Values::Bool(&bools),
            validity: None,
        },
    ];
    let mut out = Vec::new();
    let n = encode(
        &mut out,
        &Batch {
            columns: &cols,
            rows: 8,
            selection: None,
        },
        &[],
    );
    assert_eq!(n, 8);
    for (i, r) in rows(&out).iter().enumerate() {
        let t = text(r);
        assert_eq!(t[0].as_deref(), Some(want[i]));
        assert_eq!(t[1].as_deref(), Some(want32[i]));
        assert_eq!(t[2].as_deref(), Some(want16[i]));
        assert_eq!(t[3].as_deref(), Some(if i % 2 == 0 { "t" } else { "f" }));
    }
}

#[test]
fn bytea_text_is_hex_and_binary_is_raw() {
    // psql: select '\x00ff10'::bytea, ''::bytea  ->  \x00ff10 | \x
    let data = [0x00, 0xff, 0x10];
    let offsets = [0u32, 3, 3];
    let cols = [Column {
        values: Values::Bytea {
            offsets: &offsets,
            data: &data,
        },
        validity: None,
    }];
    let batch = Batch {
        columns: &cols,
        rows: 2,
        selection: None,
    };
    let mut out = Vec::new();
    encode(&mut out, &batch, &[]);
    assert_eq!(
        text(&rows(&out).concat()),
        [Some("\\x00ff10".into()), Some("\\x".into())]
    );
    out.clear();
    encode(&mut out, &batch, &[Format::Binary]);
    assert_eq!(rows(&out).concat(), [Some(data.to_vec()), Some(vec![])]);
}

#[test]
fn binary_is_the_send_functions_big_endian() {
    let cols = [
        Column {
            values: Values::Int16(&[-2]),
            validity: None,
        },
        Column {
            values: Values::Int32(&[258]),
            validity: None,
        },
        Column {
            values: Values::Int64(&[-1]),
            validity: None,
        },
        Column {
            values: Values::Float64(&[1.0]),
            validity: None,
        },
        Column {
            values: Values::Bool(&[1]),
            validity: None,
        },
        Column {
            values: Values::Text {
                offsets: &[0, 2],
                data: b"hi",
            },
            validity: None,
        },
    ];
    let mut out = Vec::new();
    encode(
        &mut out,
        &Batch {
            columns: &cols,
            rows: 1,
            selection: None,
        },
        &[Format::Binary],
    );
    let r = rows(&out).remove(0);
    let want: [&[u8]; 6] = [
        &[0xff, 0xfe],
        &[0, 0, 1, 2],
        &[0xff; 8],
        &[0x3f, 0xf0, 0, 0, 0, 0, 0, 0],
        &[1],
        b"hi",
    ];
    for (got, want) in r.iter().zip(want) {
        assert_eq!(got.as_deref(), Some(want));
    }
}

#[test]
fn nulls_selection_and_per_column_formats() {
    let v = [10i32, 11, 12, 13];
    let valid = [0b1011u8];
    let f = [0.5f64, 1.5, 2.5, 3.5];
    let cols = [
        Column {
            values: Values::Int32(&v),
            validity: Some(&valid),
        },
        Column {
            values: Values::Float64(&f),
            validity: None,
        },
    ];
    let sel = [3u32, 2, 0];
    let batch = Batch {
        columns: &cols,
        rows: 4,
        selection: Some(&sel),
    };
    assert_eq!((batch.len(), batch.is_empty()), (3, false));
    let mut out = Vec::new();
    assert_eq!(encode(&mut out, &batch, &[Format::Binary, Format::Text]), 3);
    let r = rows(&out);
    assert_eq!(r[0][0].as_deref(), Some(&13i32.to_be_bytes()[..]));
    assert_eq!(r[1][0], None);
    assert_eq!(r[2][0].as_deref(), Some(&10i32.to_be_bytes()[..]));
    assert_eq!(text(&r[0][1..]), [Some("3.5".into())]);
    let empty = Batch {
        columns: &cols,
        rows: 4,
        selection: Some(&[]),
    };
    assert!(empty.is_empty());
}

#[test]
fn a_selection_repeating_a_long_row_fits_the_estimate() {
    let long = [b'x'; 300];
    let offsets = [0, 1, 301];
    let mut data = vec![b'a'];
    data.extend_from_slice(&long);
    let cols = [
        Column {
            values: Values::Text {
                offsets: &offsets,
                data: &data,
            },
            validity: None,
        },
        Column {
            values: Values::Bytea {
                offsets: &offsets,
                data: &data,
            },
            validity: None,
        },
    ];
    let sel = [1, 1, 1, 1, 0];
    let batch = Batch {
        columns: &cols,
        rows: 2,
        selection: Some(&sel),
    };
    let mut out = b"kept".to_vec();
    assert_eq!(encode(&mut out, &batch, &[Format::Text]), 5);
    assert_eq!(&out[..4], b"kept");
    let got = rows(&out[4..]);
    assert_eq!(got.len(), 5);
    assert_eq!(got[3][0].as_deref(), Some(&long[..]));
    assert_eq!(got[3][1].as_ref().map(Vec::len), Some(2 + 600));
    assert_eq!(got[4][0].as_deref(), Some(&b"a"[..]));
    // The estimate is exact here, so the buffer grew to exactly what was written.
    assert_eq!(out.len(), 4 + 3688);
    assert_eq!(out.capacity(), out.len());
    // A sliced column, offsets not starting at 0, with no selection: exact too.
    let sliced = [1, 301];
    let cols = [
        Column {
            values: Values::Text {
                offsets: &sliced,
                data: &data,
            },
            validity: None,
        },
        Column {
            values: Values::Bytea {
                offsets: &sliced,
                data: &data,
            },
            validity: None,
        },
    ];
    let mut out = Vec::new();
    encode(
        &mut out,
        &Batch {
            columns: &cols,
            rows: 1,
            selection: None,
        },
        &[Format::Text],
    );
    assert_eq!((out.len(), out.capacity()), (917, 917));
    assert_eq!(rows(&out)[0][0].as_deref(), Some(&long[..]));
}

#[test]
fn write_u64_writes_decimal() {
    for n in [0u64, 9, 10, 99, 100, 12345, u64::MAX] {
        let mut b = Vec::new();
        write_u64(&mut b, n);
        assert_eq!(b, n.to_string().into_bytes());
    }
}

fn naive(v: &Values<'_>, r: usize) -> String {
    match v {
        Values::Int16(x) => x[r].to_string(),
        Values::Int32(x) => x[r].to_string(),
        Values::Int64(x) => x[r].to_string(),
        Values::Bool(x) => if x[r / 8] >> (r % 8) & 1 == 1 {
            "t"
        } else {
            "f"
        }
        .into(),
        Values::Text { offsets, data } => {
            String::from_utf8(data[offsets[r] as usize..offsets[r + 1] as usize].to_vec()).unwrap()
        }
        Values::Bytea { offsets, data } => {
            let s: String = data[offsets[r] as usize..offsets[r + 1] as usize]
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            format!("\\x{s}")
        }
        Values::Float64(_) => unreachable!(),
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]
    #[test]
    fn text_equals_the_naive_formatter(
        a in proptest::collection::vec(any::<i64>(), 1..64),
        valid in proptest::collection::vec(any::<u8>(), 8),
        strs in proptest::collection::vec("[a-z]{0,12}", 64),
        b16 in proptest::collection::vec(any::<i16>(), 64),
        b32 in proptest::collection::vec(any::<i32>(), 64),
        bools in proptest::collection::vec(any::<u8>(), 8),
        blobs in proptest::collection::vec(proptest::collection::vec(any::<u8>(), 0..6), 64),
    ) {
        let n = a.len();
        let mut offsets = vec![0u32];
        let mut data = Vec::new();
        for s in &strs { data.extend_from_slice(s.as_bytes()); offsets.push(data.len() as u32); }
        let mut boff = vec![0u32];
        let mut bdata = Vec::new();
        for b in &blobs { bdata.extend_from_slice(b); boff.push(bdata.len() as u32); }
        let cols = [
            Column { values: Values::Int64(&a), validity: Some(&valid) },
            Column { values: Values::Text { offsets: &offsets, data: &data }, validity: None },
            Column { values: Values::Int16(&b16), validity: Some(&valid) },
            Column { values: Values::Int32(&b32), validity: None },
            Column { values: Values::Bool(&bools), validity: None },
            Column { values: Values::Bytea { offsets: &boff, data: &bdata }, validity: Some(&valid) },
        ];
        let mut out = Vec::new();
        encode(&mut out, &Batch { columns: &cols, rows: n, selection: None }, &[]);
        let got = rows(&out);
        prop_assert_eq!(got.len(), n);
        for (r, row) in got.iter().enumerate() {
            for (c, col) in cols.iter().enumerate() {
                let want = match col.validity {
                    Some(v) if v[r / 8] >> (r % 8) & 1 == 0 => None,
                    _ => Some(naive(&col.values, r)),
                };
                prop_assert_eq!(text(&row[c..=c]).remove(0), want);
            }
        }
    }
}
