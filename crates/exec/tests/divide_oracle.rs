//! Which partition Postgres 17 puts a row in (AC-90): its hashes of values of every kind that a table
//! may be divided by, and the partitions it gives to rows of several columns with nulls.
//! `PSCALE_RECORD=1` with `PSCALE_PG17` records `fixtures/divide*.tsv` anew.

mod common;

use std::fmt::Write as _;
use std::path::PathBuf;

use common::pg;
use pscale_exec::divide::{Share, Shares, divides, hash};
use pscale_exec::expr::Expr;
use pscale_exec::scalar::eval::{Env, eval_row};
use pscale_exec::testgen::Rng;
use pscale_exec::types::{Datum, SqlType, TypeKind};

/// The kinds, and the function that hashes each.
const KINDS: [(TypeKind, &str); 27] = [
    (TypeKind::Bool, "hashcharextended(v::int::\"char\""),
    (TypeKind::Char, "hashcharextended(v"),
    (TypeKind::Int2, "hashint2extended(v"),
    (TypeKind::Int4, "hashint4extended(v"),
    (TypeKind::Int8, "hashint8extended(v"),
    (TypeKind::Float4, "hashfloat4extended(v"),
    (TypeKind::Float8, "hashfloat8extended(v"),
    (TypeKind::Numeric, "hash_numeric_extended(v"),
    (TypeKind::Text, "hashtextextended(v"),
    (TypeKind::Varchar, "hashtextextended(v"),
    (TypeKind::Bpchar, "hashbpcharextended(v"),
    (TypeKind::Name, "hashnameextended(v"),
    (TypeKind::Bytea, "hashtextextended(convert_from(v, 'UTF8')"),
    (TypeKind::Uuid, "uuid_hash_extended(v"),
    (TypeKind::Date, "hashint4extended(v - date '2000-01-01'"),
    (TypeKind::Time, "time_hash_extended(v"),
    (TypeKind::TimeTz, "timetz_hash_extended(v"),
    (TypeKind::Timestamp, "timestamp_hash_extended(v"),
    (
        TypeKind::TimestampTz,
        "timestamp_hash_extended(v at time zone 'UTC'",
    ),
    (TypeKind::Interval, "interval_hash_extended(v"),
    (TypeKind::Inet, "hashinetextended(v"),
    (TypeKind::Cidr, "hashinetextended(v"),
    (TypeKind::Macaddr, "hashmacaddrextended(v"),
    (TypeKind::Macaddr8, "hashmacaddr8extended(v"),
    (TypeKind::Oid, "hashoidextended(v"),
    (TypeKind::Regclass, "hashoidextended(v"),
    (TypeKind::Regtype, "hashoidextended(v"),
];

/// Values of a kind as text: its limits, equal ones that are written otherwise, and some at random.
fn values(kind: TypeKind, r: &mut Rng) -> Vec<String> {
    let some: &[&str] = match kind {
        TypeKind::Bool => return ["t", "f"].map(String::from).into(),
        TypeKind::Char => &["a", "", "\\200", "\\377", "\\001"],
        TypeKind::Int2 => &["0", "1", "-1", "32767", "-32768"],
        TypeKind::Int4 => &["0", "1", "-1", "2147483647", "-2147483648"],
        TypeKind::Int8 => &[
            "0",
            "-1",
            "4294967296",
            "-4294967297",
            "9223372036854775807",
        ],
        TypeKind::Float4 | TypeKind::Float8 => &[
            "0",
            "-0",
            "1.5",
            "NaN",
            "Infinity",
            "-Infinity",
            "1e-30",
            "0.1",
        ],
        TypeKind::Numeric => &[
            "0",
            "0.000",
            "1",
            "1.0",
            "1.0000",
            "10000",
            "100000000",
            "0.0001",
            "0.00001",
            "-0.5",
            "NaN",
            "Infinity",
            "-Infinity",
            "12345678901234567890123456789012345678",
            "1234567890.1234567890123456789",
            "99999999999999999999999999999999999999",
            "0.00000000000000000000000000000000000001",
            "9999.9999",
            "500050005000",
            "10000.0001",
        ],
        TypeKind::Date => &[
            "2024-02-29",
            "1999-12-31",
            "0001-01-01",
            "2000-01-01",
            "5874897-12-31",
        ],
        TypeKind::Time => &["00:00:00", "24:00:00", "12:34:56.7"],
        TypeKind::TimeTz => &["10:00:00+00", "12:00:00+02", "24:00:00-15", "01:00:00+15"],
        TypeKind::Timestamp => &[
            "2024-02-29 01:02:03",
            "infinity",
            "-infinity",
            "1999-12-31 00:00:00",
        ],
        TypeKind::TimestampTz => &[
            "2024-02-29 01:02:03+00",
            "infinity",
            "1999-12-31 00:00:00+05",
        ],
        TypeKind::Interval => &[
            "1 mon",
            "30 days",
            "-1 day",
            "720:00:00",
            "infinity",
            "100000000 years",
        ],
        TypeKind::Inet => &[
            "10.0.0.1",
            "10.0.0.0/8",
            "::1",
            "10.0.0.1/8",
            "0.0.0.0/0",
            "fe80::1/64",
        ],
        TypeKind::Cidr => &["10.0.0.1/32", "10.0.0.0/8", "::/0", "0.0.0.0/0"],
        TypeKind::Macaddr => &[
            "08:00:2b:01:02:03",
            "ff:ff:ff:ff:ff:ff",
            "00:00:00:00:00:00",
        ],
        TypeKind::Macaddr8 => &[
            "08:00:2b:01:02:03:04:05",
            "ff:ff:ff:ff:ff:ff:ff:ff",
            "00:00:00:00:00:00:00:01",
        ],
        TypeKind::Oid => &["0", "1", "4294967295"],
        TypeKind::Regclass => &["1259", "4294967295"],
        TypeKind::Regtype => &["23", "4294967295"],
        TypeKind::Uuid => {
            let two = |r: &mut Rng| r.next_u64();
            return (0..5)
                .map(|_| format!("{:016x}{:016x}", two(r), two(r)))
                .collect();
        }
        // Every length around the blocks of twelve bytes, and with bytes over 127.
        _ => {
            let all = (0..40).map(|n| {
                let each = (0..n).map(|_| ["a", "z", "é", "0", " x"][r.below(5) as usize]);
                each.collect::<String>()
            });
            return all.chain(["a  ".into()]).collect();
        }
    };
    let mut all: Vec<String> = some.iter().map(|s| String::from(*s)).collect();
    for _ in 0..12 {
        let v = r.next_u64();
        match kind {
            TypeKind::Int2 => all.push((v as i16).to_string()),
            TypeKind::Int4 => all.push((v as i32).to_string()),
            TypeKind::Int8 => all.push((v as i64).to_string()),
            TypeKind::Numeric => {
                let digits = v.to_string();
                let at = r.below(digits.len() as u64) as usize;
                all.push(format!("{}.{}", &digits[..at.max(1)], &digits[at.max(1)..]));
            }
            _ => {}
        }
    }
    all
}

fn read(text: &str, kind: TypeKind) -> Datum {
    let of = Expr::lit(Datum::Text(text.into())).cast(SqlType::of(kind));
    eval_row(&of, &[], &Env::default()).unwrap_or_else(|e| panic!("{text} as {kind:?}: {e:?}"))
}

fn fixture(name: &str, script: impl FnOnce() -> String) -> Vec<String> {
    let path = format!("{}/tests/fixtures/{name}.tsv", env!("CARGO_MANIFEST_DIR"));
    let path = PathBuf::from(path);
    if std::env::var_os("PSCALE_RECORD").is_some() {
        let conn = pg::conninfo().expect("PSCALE_PG17 names a server");
        std::fs::write(&path, pg::run(&conn, &script())).unwrap();
    }
    let text = std::fs::read_to_string(&path).unwrap();
    text.lines().map(String::from).collect()
}

#[test]
fn a_value_has_the_hash_that_postgres_gives_it() {
    let r = &mut Rng::new(1);
    let cases: Vec<(TypeKind, &str, String)> = (KINDS.iter())
        .flat_map(|(k, f)| values(*k, r).into_iter().map(|v| (*k, *f, v)))
        .collect();
    let recorded = fixture("divide", || {
        let mut s = String::from("SET timezone = 'UTC';\n");
        for (kind, f, v) in &cases {
            let v = pg::quote(v);
            // `character` alone is of one character.
            let ty = SqlType::of(*kind).to_string();
            let _ = writeln!(
                s,
                "SELECT {f}, 8816678312871386365) FROM (SELECT {v}::{ty} AS v);"
            );
        }
        s
    });
    assert_eq!(recorded.len(), cases.len(), "record it again");
    for ((kind, _, text), theirs) in cases.iter().zip(&recorded) {
        let theirs = theirs.parse::<i64>().unwrap() as u64;
        // Of a row with one column: `hash_combine64(0, theirs)`.
        let one = theirs.wrapping_add(0x49a0_f4dd_15e5_a8e3);
        assert!(divides(*kind));
        assert_eq!(
            hash([&read(text, *kind)]).unwrap(),
            one,
            "{text} as {kind:?}"
        );
    }
}

#[test]
fn rows_go_where_postgres_puts_them() {
    let r = &mut Rng::new(2);
    let kinds = [
        TypeKind::Int8,
        TypeKind::Text,
        TypeKind::Numeric,
        TypeKind::Date,
    ];
    let rows: Vec<[Option<String>; 4]> = (0..500)
        .map(|_| {
            kinds.map(|k| {
                let some = values(k, r);
                (r.below(4) > 0).then(|| some[r.below(some.len() as u64) as usize].clone())
            })
        })
        .collect();
    // Of three moduli, and one share that nobody has.
    let shares: Vec<Share> = [(2, 0), (4, 1), (12, 3), (12, 7)]
        .map(|(modulus, remainder)| Share { modulus, remainder })
        .into();
    let recorded = fixture("divide_rows", || {
        let mut s = String::from(
            "CREATE TEMP TABLE t (n int, a int8, b text, c numeric, d date) PARTITION BY HASH (a, b, c, d);\n",
        );
        for (i, p) in shares.iter().enumerate() {
            let _ = writeln!(
                s,
                "CREATE TEMP TABLE p{i} PARTITION OF t FOR VALUES WITH (MODULUS {}, REMAINDER {});",
                p.modulus, p.remainder
            );
        }
        s += "CREATE TEMP TABLE no_place (n int);\n";
        for (n, row) in rows.iter().enumerate() {
            let v = |i: usize| row[i].as_ref().map_or("NULL".into(), |v| pg::quote(v));
            let _ = writeln!(
                s,
                "DO $$ BEGIN INSERT INTO t VALUES ({n}, {}, {}, {}, {}); \
                 EXCEPTION WHEN check_violation THEN INSERT INTO no_place VALUES ({n}); END $$;",
                v(0),
                v(1),
                v(2),
                v(3)
            );
        }
        s + "SELECT p FROM (SELECT n, tableoid::regclass::text AS p FROM t \
             UNION ALL SELECT n, 'none' FROM no_place) x ORDER BY n;\n"
    });
    assert_eq!(recorded.len(), rows.len(), "record it again");
    let found = Shares::new(shares);
    for (row, theirs) in rows.iter().zip(&recorded) {
        let values: Vec<Datum> = (row.iter().zip(kinds))
            .map(|(v, k)| v.as_ref().map_or(Datum::Null, |v| read(v, k)))
            .collect();
        let ours = found.find(hash(&values).unwrap());
        let ours = ours.map_or("none".into(), |i| format!("p{i}"));
        assert_eq!(ours, *theirs, "{row:?}");
    }
}
