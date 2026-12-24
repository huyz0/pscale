use super::*;
use crate::testkit::messages;

/// `CopyAttributeOutText`, a byte at a time.
fn plain_text(v: &str, delimiter: u8) -> Vec<u8> {
    let mut out = Vec::new();
    for c in v.bytes() {
        match c {
            0x08 => out.extend(b"\\b"),
            0x0b => out.extend(b"\\v"),
            0x0c => out.extend(b"\\f"),
            b'\n' => out.extend(b"\\n"),
            b'\r' => out.extend(b"\\r"),
            b'\t' => out.extend(b"\\t"),
            c if c == delimiter || c == b'\\' => out.extend([b'\\', c]),
            c => out.push(c),
        }
    }
    out
}

/// `CopyAttributeOutCSV`, a byte at a time.
fn plain_csv(v: &str, s: &CsvStyle<'_>, always: bool, only: bool) -> Vec<u8> {
    let special = |c: u8| [s.delimiter, s.quote, b'\n', b'\r'].contains(&c);
    let quotes = always || v.as_bytes() == s.null || (only && v == "\\.") || v.bytes().any(special);
    if !quotes {
        return v.into();
    }
    let mut out = vec![s.quote];
    for c in v.bytes() {
        if c == s.quote || c == s.escape {
            out.push(s.escape);
        }
        out.push(c);
    }
    out.push(s.quote);
    out
}

/// Texts of every length around the ones that are looked through at once, each with something
/// special at each place, and texts that are special as a whole.
fn texts() -> Vec<String> {
    let mut all: Vec<String> = ["", "\\.", "\\N", "nil", "é\t\"ü"].map(Into::into).into();
    for len in [1, 2, 15, 16, 17, 33] {
        all.push("a".repeat(len));
        for at in 0..len {
            for c in "\t\n\r\u{8}\u{b}\u{c}\u{1}\\\",;|'~".chars() {
                let mut s = "a".repeat(len);
                s.replace_range(at..=at, &c.to_string());
                all.push(s);
            }
        }
    }
    all
}

/// The bodies of the messages of `batch`.
fn rows(batch: &Batch<'_>, style: &CopyStyle<'_>) -> Vec<Vec<u8>> {
    let mut out = b"before".to_vec();
    assert_eq!(encode(&mut out, batch, style), batch.len());
    let all = messages(out.strip_prefix(b"before").unwrap());
    assert!(all.iter().all(|m| m.0 == b'd'));
    all.into_iter().map(|m| m.1.to_vec()).collect()
}

fn joined(values: &[Vec<u8>], delimiter: u8) -> Vec<u8> {
    [&values.join(&delimiter)[..], b"\n"].concat()
}

#[test]
fn texts_are_escaped_as_postgres_escapes_them() {
    let all = texts();
    let mut offsets = vec![0u32];
    let mut data = Vec::new();
    for s in &all {
        data.extend_from_slice(s.as_bytes());
        offsets.push(data.len() as u32);
    }
    let column = Column {
        values: Values::Text {
            offsets: &offsets,
            data: &data,
        },
        validity: None,
    };
    for width in [1, 2] {
        let columns = vec![column; width];
        let batch = Batch {
            columns: &columns,
            rows: all.len(),
            selection: None,
        };
        for delimiter in [b'\t', b'|', b';', 0x01] {
            let null = b"\\N";
            let got = rows(&batch, &CopyStyle::Text { delimiter, null });
            for (got, v) in got.iter().zip(&all) {
                let one = plain_text(v, delimiter);
                assert_eq!(*got, joined(&vec![one; width], delimiter), "{v:?}");
            }
        }
        for (quote, escape, null) in [
            (b'"', b'"', &b""[..]),
            (b'"', b'\\', b"nil"),
            (b'\'', b'~', b""),
        ] {
            for quoted in [&[][..], &[false, true][2 - width..]] {
                let style = CsvStyle {
                    delimiter: b',',
                    null,
                    quote,
                    escape,
                    quoted,
                };
                let got = rows(&batch, &CopyStyle::Csv(style));
                for (got, v) in got.iter().zip(&all) {
                    let one = |i| {
                        let always = quoted.get(i) == Some(&true);
                        plain_csv(v, &style, always, width == 1)
                    };
                    let all: Vec<_> = (0..width).map(one).collect();
                    assert_eq!(*got, joined(&all, b','), "{v:?}");
                }
            }
        }
    }
}

const TEXT: CopyStyle<'_> = CopyStyle::Text {
    delimiter: b'\t',
    null: b"\\N",
};

const CSV: CsvStyle<'_> = CsvStyle {
    delimiter: b',',
    null: b"",
    quote: b'"',
    escape: b'"',
    quoted: &[],
};

#[test]
fn each_kind_of_value_is_written() {
    let valid = [0b1101];
    let bytea = Values::Bytea {
        offsets: &[0, 3, 3, 3, 4],
        data: b"\x00\\\xffz",
    };
    let columns = [
        Values::Int16(&[-7, 0, 1, 2]),
        Values::Int32(&[i32::MIN, 0, 1, 2]),
        Values::Int64(&[i64::MIN, 0, 1, 2]),
        Values::Bool(&[0b0101]),
        Values::Float64(&[-1.5e300, 0.0, f64::NAN, 2.0]),
        bytea,
    ];
    let columns = columns.map(|values| Column {
        values,
        validity: Some(&valid),
    });
    let batch = Batch {
        columns: &columns,
        rows: 4,
        selection: Some(&[0, 1, 3]),
    };
    let shown = |style: &CopyStyle<'_>| -> Vec<String> {
        let all = rows(&batch, style).into_iter();
        all.map(|r| String::from_utf8(r).unwrap()).collect()
    };
    let first = "-7,-2147483648,-9223372036854775808,t,-1.5e+300,";
    assert_eq!(
        shown(&CopyStyle::Csv(CSV)),
        [
            format!("{first}\\x005cff\n"),
            ",,,,,\n".into(),
            "2,2,2,f,2,\\x7a\n".into(),
        ]
    );
    // A `bytea`'s backslash is one of the text format's too.
    assert_eq!(
        shown(&TEXT),
        [
            format!("{}\\\\x005cff\n", first.replace(',', "\t")),
            "\\N\t\\N\t\\N\t\\N\t\\N\t\\N\n".into(),
            "2\t2\t2\tf\t2\t\\\\x7a\n".into(),
        ]
    );
    // What numbers are written with can be special too.
    let (one, minus) = (&columns[1..2], &columns[..1]);
    for (columns, style, wanted) in [
        (
            one,
            CopyStyle::Text {
                delimiter: b'-',
                null: b"",
            },
            "\\-2147483648\n",
        ),
        (
            one,
            CopyStyle::Csv(CsvStyle {
                quote: b'4',
                escape: b'4',
                ..CSV
            }),
            "4-21447448364484\n",
        ),
        (
            one,
            CopyStyle::Csv(CsvStyle {
                delimiter: b'8',
                ..CSV
            }),
            "\"-2147483648\"\n",
        ),
        (
            minus,
            CopyStyle::Csv(CsvStyle { null: b"-7", ..CSV }),
            "\"-7\"\n",
        ),
        (
            minus,
            CopyStyle::Csv(CsvStyle {
                quoted: &[true],
                ..CSV
            }),
            "\"-7\"\n",
        ),
    ] {
        let batch = Batch {
            columns,
            rows: 1,
            selection: None,
        };
        assert_eq!(rows(&batch, &style), [wanted.as_bytes()]);
    }
}

#[test]
fn binary_rows_are_those_of_a_data_row() {
    let columns = [
        Column {
            values: Values::Int32(&[7, 8, 9]),
            validity: Some(&[0b101]),
        },
        Column {
            values: Values::Bool(&[0b100]),
            validity: None,
        },
    ];
    let batch = Batch {
        columns: &columns,
        rows: 3,
        selection: None,
    };
    let got = rows(&batch, &CopyStyle::Binary { before: b"head" });
    assert_eq!(got[0], b"head\0\x02\0\0\0\x04\0\0\0\x07\0\0\0\x01\0");
    assert_eq!(got[1], b"\0\x02\xff\xff\xff\xff\0\0\0\x01\0");
    assert_eq!(got[2], b"\0\x02\0\0\0\x04\0\0\0\x09\0\0\0\x01\x01");
}

#[test]
fn rows_may_have_no_columns() {
    let batch = Batch {
        columns: &[],
        rows: 2,
        selection: None,
    };
    assert_eq!(rows(&batch, &TEXT), [b"\n", b"\n"]);
    let got = rows(&batch, &CopyStyle::Binary { before: b"" });
    assert_eq!(got, [[0, 0], [0, 0]]);
}
