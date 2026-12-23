//! The tables of the shapes benchmark, the same rows in every run.

use std::fmt::Write as _;
use std::path::Path;

use pscale_exec::scalar::Style;
use pscale_exec::scalar::eval::Env;
use pscale_exec::scalar::ops::{output, parse};
use pscale_exec::types::{Datum, SqlType, TypeKind};

/// Rows of the tables that are not of large documents.
const ROWS: u64 = 200_000;

pub struct Table {
    pub name: &'static str,
    pub columns: Vec<(&'static str, SqlType)>,
    pub rows: Vec<Vec<Datum>>,
}

/// A xorshift generator.
struct Draw(u64);

impl Draw {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 >> 3
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    /// Below `n`, half of the draws in the first `n / 2^10`, most in one value of a small `n`.
    fn skewed(&mut self, n: u64) -> u64 {
        let u = self.below(1 << 20) as f64 / f64::from(1 << 20);
        ((n as f64).powf(u) - 1.0) as u64
    }

    fn words(&mut self, n: u64) -> String {
        const WORDS: [&str; 16] = [
            "the",
            "quick",
            "brown",
            "fox",
            "jumps",
            "over",
            "lazy",
            "dog",
            "order",
            "shipped",
            "pending",
            "customer",
            "warehouse",
            "a",
            "of",
            "invoice",
        ];
        let mut s = String::new();
        for i in 0..n {
            if i > 0 {
                s.push(' ');
            }
            s.push_str(WORDS[self.below(16) as usize]);
        }
        s
    }
}

fn text(s: impl Into<String>) -> Datum {
    Datum::Text(s.into().into())
}

fn read(s: &str, kind: TypeKind) -> Datum {
    parse(s, SqlType::of(kind), &Env::default()).expect("a value of the type")
}

/// Columns of many cardinalities and null rates.
fn facts(d: &mut Draw) -> Table {
    let rows = (0..ROWS).map(|i| {
        let (n, m) = (d.next(), d.next());
        let or_null = |null: bool, v: Datum| if null { Datum::Null } else { v };
        vec![
            Datum::Int8(i as i64),
            Datum::Int8((i * 7_919 % ROWS) as i64),
            Datum::Int4(d.below(8) as i32),
            Datum::Int4(d.below(50_000) as i32),
            Datum::Int4(d.skewed(50_000) as i32),
            or_null(n.is_multiple_of(2), Datum::Int4((m % 1_000) as i32)),
            or_null(!n.is_multiple_of(20), Datum::Int8((m % 1_000) as i64)),
            Datum::Float8((m % 1_000_003) as f64 / 97.0),
            Datum::Bool(m % 3 == 0),
            Datum::Date((m % 3_650) as i32),
            Datum::Timestamp((m % 315_360_000) as i64 * 1_000_000),
            read(
                &format!("{}.{:02}", n % 100_000, m % 100),
                TypeKind::Numeric,
            ),
            read(
                &format!("{}{:018}.{:06}", n % 90 + 10, m, n % 1_000_000),
                TypeKind::Numeric,
            ),
            Datum::Uuid((u128::from(n) << 64 | u128::from(m)).to_be_bytes()),
        ]
    });
    let rows = rows.collect();
    let numeric = SqlType::of(TypeKind::Numeric);
    Table {
        name: "facts",
        columns: vec![
            ("id", SqlType::INT8),
            ("uniq", SqlType::INT8),
            ("few", SqlType::INT4),
            ("many", SqlType::INT4),
            ("skew", SqlType::INT4),
            ("half", SqlType::INT4),
            ("rare", SqlType::INT8),
            ("f", SqlType::FLOAT8),
            ("b", SqlType::of(TypeKind::Bool)),
            ("d", SqlType::of(TypeKind::Date)),
            ("ts", SqlType::of(TypeKind::Timestamp)),
            ("price", numeric),
            ("big", numeric),
            ("u", SqlType::of(TypeKind::Uuid)),
        ],
        rows,
    }
}

/// Strings short and long, repeated and unique, ASCII and not.
fn strings(d: &mut Draw) -> Table {
    const PLACES: [&str; 8] = [
        "Zürich",
        "São Paulo",
        "東京都港区",
        "Kraków",
        "Malmö",
        "Београд",
        "Αθήνα",
        "Đà Nẵng",
    ];
    const STATES: [&str; 5] = ["new", "paid", "shipped", "returned", "cancelled"];
    let rows = (0..ROWS).map(|i| {
        let n = d.next();
        let long = d.below(8) + 60;
        vec![
            Datum::Int8(i as i64),
            text(STATES[(n % 5) as usize]),
            text(format!("k{:06}", n % ROWS)),
            text(format!("user{}@example-{}.com", n % 1_000_003, n % 97)),
            text(d.words(6)),
            text(d.words(long)),
            text(format!("{} {}", PLACES[(n % 8) as usize], n % 1_000)),
            text(format!("{},{},{}", n % 1_000, n % 77, n % 10)),
            Datum::Bytea(n.to_be_bytes().repeat(4).as_slice().into()),
        ]
    });
    let rows = rows.collect();
    Table {
        name: "strings",
        columns: vec![
            ("id", SqlType::INT8),
            ("state", SqlType::TEXT),
            ("code", SqlType::TEXT),
            ("email", SqlType::TEXT),
            ("title", SqlType::TEXT),
            ("body", SqlType::TEXT),
            ("place", SqlType::TEXT),
            ("csv", SqlType::TEXT),
            ("raw", SqlType::of(TypeKind::Bytea)),
        ],
        rows,
    }
}

/// Forty columns, of which a query reads a few.
fn wide(d: &mut Draw) -> Table {
    const NAMES: [&str; 40] = [
        "c0", "c1", "c2", "c3", "c4", "c5", "c6", "c7", "c8", "c9", "c10", "c11", "c12", "c13",
        "c14", "c15", "c16", "c17", "c18", "c19", "c20", "c21", "c22", "c23", "c24", "c25", "c26",
        "c27", "c28", "c29", "c30", "c31", "c32", "c33", "c34", "c35", "c36", "c37", "c38", "c39",
    ];
    let ty = |i: usize| match i % 4 {
        0 => SqlType::INT8,
        1 => SqlType::INT4,
        2 => SqlType::TEXT,
        _ => SqlType::FLOAT8,
    };
    let rows = (0..ROWS / 4).map(|r| {
        let columns = (0..NAMES.len()).map(|i| {
            let n = d.next();
            match i % 4 {
                0 if i == 0 => Datum::Int8(r as i64),
                _ if i > 3 && n.is_multiple_of(7) => Datum::Null,
                0 => Datum::Int8((n % 100_000) as i64),
                1 => Datum::Int4((n % 1_000) as i32),
                2 => text(format!("value {}", n % 10_000)),
                _ => Datum::Float8((n % 100_000) as f64 / 8.0),
            }
        });
        columns.collect()
    });
    let rows = rows.collect();
    Table {
        name: "wide",
        columns: (0..NAMES.len()).map(|i| (NAMES[i], ty(i))).collect(),
        rows,
    }
}

fn person(d: &mut Draw, i: u64) -> String {
    let (n, m) = (d.next(), d.next());
    format!(
        r#"{{"id": {i}, "name": "user {}", "age": {}, "active": {}, "score": {}.{}, "tags": ["t{}", "t{}"], "address": {{"city": "Springfield", "zip": "{:05}"}}, "note": null}}"#,
        n % 10_000,
        m % 90,
        n.is_multiple_of(2),
        m % 1_000,
        m % 100,
        n % 20,
        m % 20,
        n % 100_000,
    )
}

/// `rows` documents, small, or of `members` more members and `items` array elements.
fn documents(d: &mut Draw, name: &'static str, rows: u64, members: u64, items: u64) -> Table {
    let rows = (0..rows).map(|i| {
        let mut doc = person(d, i);
        if members > 0 {
            doc.pop();
            for k in 0..members {
                let n = d.next();
                let _ = match k % 3 {
                    0 => write!(doc, r#", "field_{k}": {}"#, n % 100_000),
                    1 => write!(doc, r#", "field_{k}": "{}""#, d.words(5)),
                    _ => write!(doc, r#", "field_{k}": "caf\u00e9 \"{}\"\n""#, n % 100),
                };
            }
            doc.push_str(r#", "items": ["#);
            for k in 0..items {
                let n = d.next();
                let comma = if k > 0 { ", " } else { "" };
                let _ = write!(
                    doc,
                    r#"{comma}{{"sku": "s{}", "qty": {}, "price": {}.{:02}}}"#,
                    n % 5_000,
                    n % 9 + 1,
                    n % 500,
                    n % 100,
                );
            }
            doc.push_str("]}");
        }
        vec![
            Datum::Int8(i as i64),
            read(&doc, TypeKind::Json),
            read(&doc, TypeKind::Jsonb),
            text(doc),
        ]
    });
    let rows = rows.collect();
    Table {
        name,
        columns: vec![
            ("id", SqlType::INT8),
            ("j", SqlType::of(TypeKind::Json)),
            ("b", SqlType::of(TypeKind::Jsonb)),
            ("t", SqlType::TEXT),
        ],
        rows,
    }
}

pub fn all() -> Vec<Table> {
    let mut d = Draw(0x9E37_79B9_7F4A_7C15);
    vec![
        facts(&mut d),
        strings(&mut d),
        wide(&mut d),
        documents(&mut d, "small", ROWS / 4, 0, 0),
        documents(&mut d, "medium", ROWS / 20, 12, 10),
        documents(&mut d, "large", ROWS / 400, 60, 300),
    ]
}

/// Writes each table as `<name>.copy` in Postgres's text format, and `load.sql`.
pub fn dump(dir: &Path) {
    let mut load = String::new();
    for t in all() {
        let columns: Vec<String> = t
            .columns
            .iter()
            .map(|(n, ty)| format!("{n} {}", ty.kind.name()))
            .collect();
        let file = dir.join(format!("{}.copy", t.name));
        let _ = writeln!(
            load,
            "create unlogged table {} ({}, primary key ({}));\n\\copy {0} from '{}'",
            t.name,
            columns.join(", "),
            t.columns[0].0,
            file.display()
        );
        let mut out = String::new();
        let mut one = String::new();
        for r in &t.rows {
            for (i, v) in r.iter().enumerate() {
                if i > 0 {
                    out.push('\t');
                }
                if v.is_null() {
                    out.push_str("\\N");
                    continue;
                }
                one.clear();
                output(v, &Style::DEFAULT, &mut one);
                for ch in one.chars() {
                    match ch {
                        '\\' => out.push_str("\\\\"),
                        '\n' => out.push_str("\\n"),
                        '\t' => out.push_str("\\t"),
                        _ => out.push(ch),
                    }
                }
            }
            out.push('\n');
        }
        std::fs::write(file, out).expect("the directory is writable");
    }
    load.push_str("vacuum analyze;\n");
    std::fs::write(dir.join("load.sql"), load).expect("the directory is writable");
}
