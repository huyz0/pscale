//! Rows made of index entries alone (AC-300, AC-303) against the rows the entries were made of.

use pscale_catalog::covered::Covered;
use pscale_catalog::entry::{index_entry, row_key};
use pscale_exec::expr::Expr;
use pscale_exec::plan::{IndexRef, TableRef};
use pscale_exec::row::encode;
use pscale_exec::scalar::eval::{Env, eval_row};
use pscale_exec::types::{Datum, Field, Interval, Numeric, SqlType, TimeTz, TypeKind};
use pscale_sim::Entropy;
use pscale_sql::IndexDef;

/// The types whose keys hold their values exactly.
const EXACT: [TypeKind; 18] = [
    TypeKind::Bool,
    TypeKind::Int2,
    TypeKind::Int4,
    TypeKind::Int8,
    TypeKind::Date,
    TypeKind::Time,
    TypeKind::Timestamp,
    TypeKind::TimestampTz,
    TypeKind::Oid,
    TypeKind::Uuid,
    TypeKind::Macaddr,
    TypeKind::Macaddr8,
    TypeKind::Money,
    TypeKind::Char,
    TypeKind::Text,
    TypeKind::Varchar,
    TypeKind::Name,
    TypeKind::Bytea,
];

/// Those of which two that differ may have one key, or that are not read from it: only passed on the way
/// to others.
const OTHERS: [TypeKind; 13] = [
    TypeKind::Numeric,
    TypeKind::Float4,
    TypeKind::Float8,
    TypeKind::Bpchar,
    TypeKind::Interval,
    TypeKind::TimeTz,
    TypeKind::Inet,
    TypeKind::Cidr,
    TypeKind::Bit,
    TypeKind::Varbit,
    TypeKind::Jsonb,
    TypeKind::Int4.array().unwrap(),
    TypeKind::Text.array().unwrap(),
];

/// The value that `text` stands for.
fn parse(kind: TypeKind, text: &str) -> Datum {
    let e = Expr::Cast {
        arg: Box::new(Expr::lit(Datum::Text(text.into()))),
        to: SqlType::of(kind),
    };
    eval_row(&e, &[], &Env::default()).unwrap()
}

fn value(r: &mut Entropy, kind: TypeKind) -> Datum {
    let edges = [0, 1, u64::MAX, 1 << 63, i64::MAX as u64, 1 << 31, 1 << 15];
    let v = match r.below(3) {
        0 => edges[r.below(edges.len() as u64) as usize],
        1 => r.below(300),
        _ => r.below(u64::MAX),
    } as i64;
    let len = r.below(12);
    match kind {
        TypeKind::Bool => Datum::Bool(v & 1 == 1),
        TypeKind::Int2 => Datum::Int2(v as i16),
        TypeKind::Int4 => Datum::Int4(v as i32),
        TypeKind::Int8 => Datum::Int8(v),
        TypeKind::Date => Datum::Date(v as i32),
        TypeKind::Time => Datum::Time(v),
        TypeKind::Timestamp => Datum::Timestamp(v),
        TypeKind::TimestampTz => Datum::TimestampTz(v),
        TypeKind::Oid => Datum::Oid(v as u32),
        TypeKind::Uuid => Datum::Uuid((u128::from(v as u64) << 64 | u128::from(len)).to_be_bytes()),
        TypeKind::Macaddr => Datum::Word(kind, v & ((1 << 48) - 1)),
        TypeKind::Char => Datum::Word(kind, v & 0xFF),
        TypeKind::Macaddr8 | TypeKind::Money => Datum::Word(kind, v),
        TypeKind::Text | TypeKind::Varchar | TypeKind::Name => {
            let of = ['a', ' ', 'é', '日', '\u{1}', '\u{7f}'];
            let s: String = (0..len).map(|_| of[r.below(6) as usize]).collect();
            Datum::Text(s.into())
        }
        TypeKind::Bytea => {
            let b: Vec<u8> = (0..len)
                .map(|_| [0, 0, 1, 0xFF, 7][r.below(5) as usize])
                .collect();
            Datum::Bytea(b.into())
        }
        TypeKind::Numeric => Datum::Numeric(Numeric {
            mantissa: 100,
            scale: 2,
        }),
        TypeKind::Float4 => Datum::Float4(-0.0),
        TypeKind::Float8 => Datum::Float8(-0.0),
        TypeKind::Bpchar => Datum::Bpchar("a  ".into()),
        TypeKind::Interval => Datum::Interval(Interval::of_span(v.into())),
        TypeKind::TimeTz => Datum::TimeTz(TimeTz {
            micros: 5,
            zone: 60,
        }),
        TypeKind::Inet => parse(kind, ["10.0.0.0", "::1/64"][r.below(2) as usize]),
        TypeKind::Cidr => parse(kind, ["10.0.0.0/8", "::/0"][r.below(2) as usize]),
        TypeKind::Bit => parse(kind, "1"),
        TypeKind::Varbit => parse(kind, ["", "0000000001", "1"][r.below(3) as usize]),
        TypeKind::Jsonb => {
            let of = ["null", "[]", r#"{"a": [1, "\u0001", null]}"#, "\"x\""];
            parse(kind, of[r.below(4) as usize])
        }
        k if k == TypeKind::Int4.array().unwrap() => {
            parse(k, ["{}", "{0,null,-1}", "{{1},{2}}"][r.below(3) as usize])
        }
        k => parse(k, ["{}", "{a,null,\"\"}"][r.below(2) as usize]),
    }
}

/// A table, an index of it, a row, and the row's entry.
struct Case {
    table: TableRef,
    index: IndexRef,
    row: Vec<Datum>,
    entry: Vec<u8>,
    value: Vec<u8>,
}

fn some(r: &mut Entropy, columns: usize, most: u64) -> Vec<usize> {
    let mut all: Vec<usize> = (0..columns).collect();
    (0..=r.below(most.min(columns as u64)))
        .map(|_| all.remove(r.below(all.len() as u64) as usize))
        .collect()
}

fn case(r: &mut Entropy) -> Case {
    let columns = 1 + r.below(12) as usize;
    let kind = |r: &mut Entropy| match r.below(6) {
        0 => OTHERS[r.below(OTHERS.len() as u64) as usize],
        _ => EXACT[r.below(EXACT.len() as u64) as usize],
    };
    let kinds: Vec<_> = (0..columns).map(|_| kind(r)).collect();
    let table = TableRef {
        alias: None,
        id: 7,
        name: "t".into(),
        columns: kinds
            .iter()
            .map(|k| Field::new("c", SqlType::of(*k), true))
            .collect(),
        primary_key: some(r, columns, 3),
        short: None,
        scan: 0,
        heap: 0,
    };
    let index = IndexRef {
        id: 9,
        name: "i".into(),
        columns: some(r, columns, 4),
        unique: r.below(2) == 0,
    };
    let row: Vec<_> = (0..columns)
        .map(|c| match r.below(5) {
            0 if !table.primary_key.contains(&c) => Datum::Null,
            _ => value(r, kinds[c]),
        })
        .collect();
    let of = IndexDef {
        id: 9,
        name: "i".into(),
        columns: index.columns.clone(),
        classes: Vec::new(),
        unique: index.unique,
        moved: 0,
    };
    let (mut own, mut entry, mut value) = (Vec::new(), Vec::new(), Vec::new());
    row_key(&mut own, 3, &table, &row).unwrap();
    index_entry(&mut entry, &mut value, 3, &table, &of, &row, &own).unwrap();
    Case {
        table,
        index,
        row,
        entry,
        value,
    }
}

#[test]
fn a_covered_row_is_the_row_itself() {
    let (mut covered, mut refused) = (0, 0);
    for seed in 0..60_000 {
        let r = &mut Entropy::new(seed);
        let c = case(r);
        let wanted: Vec<bool> = (0..c.row.len()).map(|_| r.below(4) == 0).collect();
        let holds = |i: &usize| c.index.columns.contains(i) || c.table.primary_key.contains(i);
        let exact = |i: &usize| EXACT.contains(&c.table.columns[*i].ty.kind);
        let all = (0..c.row.len())
            .filter(|i| wanted[*i])
            .all(|i| holds(&i) && exact(&i));
        let Some(mut of) = Covered::of(&c.table, &c.index, &wanted) else {
            assert!(!all, "{seed}");
            refused += 1;
            continue;
        };
        assert!(all, "{seed}");
        covered += usize::from(wanted.contains(&true));
        let want: Vec<_> = (c.row.iter().zip(&wanted))
            .map(|(d, w)| if *w { d.clone() } else { Datum::Null })
            .collect();
        let (mut row, mut right) = (b"before".to_vec(), b"before".to_vec());
        encode(&want, &c.table.columns, &mut right).unwrap();
        of.push(&c.entry, &c.value, &mut row).unwrap();
        assert_eq!(row, right, "{seed}: {want:?}");
    }
    assert!(covered > 5_000 && refused > 5_000, "{covered} {refused}");
}

/// The same of a row's own key and columns that an index has beside, of any type, each of them as it is stored.
#[test]
fn a_row_made_of_its_key_and_columns_beside_is_the_row_itself() {
    let (mut made, mut refused) = (0, 0);
    for seed in 0..60_000 {
        let r = &mut Entropy::new(seed);
        let c = case(r);
        let mut key = Vec::new();
        row_key(&mut key, 3, &c.table, &c.row).unwrap();
        let mut beside = some(r, c.row.len(), 6);
        // One may be there twice.
        beside.extend(beside.first().copied().filter(|_| r.below(4) == 0));
        let wanted: Vec<bool> = (0..c.row.len()).map(|_| r.below(3) == 0).collect();
        let own = |i: &usize| {
            c.table.primary_key.contains(i) && EXACT.contains(&c.table.columns[*i].ty.kind)
        };
        let reads: Vec<usize> = (0..c.row.len()).filter(|i| wanted[*i]).collect();
        let all = reads.iter().all(|i| beside.contains(i) || own(i));
        let of = Covered::beside(&c.table, (&c.table.primary_key, &beside), &wanted);
        let Some(mut of) = of else {
            assert!(!all, "{seed}");
            refused += 1;
            continue;
        };
        assert!(all, "{seed}");
        assert_eq!(
            of.reads_entries(),
            !reads.iter().all(|i| beside.contains(i)),
            "{seed}"
        );
        made += usize::from(!reads.is_empty());
        let want: Vec<_> = (c.row.iter().zip(&wanted))
            .map(|(d, w)| if *w { d.clone() } else { Datum::Null })
            .collect();
        let (mut row, mut right) = (b"before".to_vec(), b"before".to_vec());
        encode(&want, &c.table.columns, &mut right).unwrap();
        // Unless it is read, nobody has it.
        let key = if of.reads_entries() { &key[..] } else { &[] };
        of.push_with(key, &[], &mut row, |n, out| {
            let (column, mut one) = (beside[n], Vec::new());
            let field = std::slice::from_ref(&c.table.columns[column]);
            encode(&c.row[column..=column], field, &mut one).unwrap();
            out.extend_from_slice(&one[3..]);
            Ok(c.row[column] != Datum::Null)
        })
        .unwrap();
        assert_eq!(row, right, "{seed}: {want:?}");
    }
    assert!(made > 5_000 && refused > 5_000, "{made} {refused}");
}

/// What a damaged entry gives is an error, or a row of what it holds then.
#[test]
fn a_damaged_entry_never_panics() {
    let (mut errors, mut rows) = (0, 0);
    for seed in 0..20_000 {
        let r = &mut Entropy::new(seed);
        let mut c = case(r);
        let holds = |i: usize| c.index.columns.contains(&i) || c.table.primary_key.contains(&i);
        let exact = |i: usize| EXACT.contains(&c.table.columns[i].ty.kind);
        let wanted: Vec<bool> = (0..c.row.len()).map(|i| holds(i) && exact(i)).collect();
        let mut of = Covered::of(&c.table, &c.index, &wanted).unwrap();
        let part = if r.below(3) == 0 {
            &mut c.value
        } else {
            &mut c.entry
        };
        let at = r.below(part.len() as u64) as usize;
        match r.below(3) {
            0 => part.truncate(at),
            1 => part[at] = r.below(256) as u8,
            _ => part.insert(at, r.below(256) as u8),
        }
        let mut row = Vec::new();
        match of.push(&c.entry, &c.value, &mut row) {
            Ok(()) => rows += 1,
            Err(e) => {
                assert_eq!(e.state.code(), "XX001", "{seed}");
                errors += 1;
            }
        }
    }
    assert!(errors > 2_000 && rows > 2_000, "{errors} {rows}");
}

#[test]
fn a_type_whose_keys_are_not_exact_covers_nothing() {
    let of = |kind| {
        let table = TableRef {
            alias: None,
            id: 7,
            name: "t".into(),
            columns: vec![Field::new("c", SqlType::of(kind), true)],
            primary_key: vec![0],
            short: None,
            scan: 0,
            heap: 0,
        };
        let index = IndexRef {
            id: 9,
            name: "i".into(),
            columns: vec![0],
            unique: false,
        };
        // One that nobody reads does no harm.
        assert!(Covered::of(&table, &index, &[false]).is_some());
        Covered::of(&table, &index, &[true]).is_some()
    };
    assert!(EXACT.into_iter().all(of));
    assert!(!OTHERS.into_iter().any(of));
}
