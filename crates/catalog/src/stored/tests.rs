use std::collections::BTreeSet;

use super::*;
use pscale_exec::types::Datum;

/// The bytes of format 2. If this test fails, databases on disk no longer open: raise
/// `FORMAT`.
#[test]
fn the_stored_rows_keep_their_bytes() {
    let hex = |b: &[u8]| b.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let table = [
        id_datum(16_384),
        Datum::Bool(false),
        text("public"),
        text("t"),
        Datum::Int4(2),
        id_datum(16_385),
        text("t_pkey"),
        ordinals(&[1, 0]),
    ];
    let name = [
        text("public"),
        text("i"),
        id_datum(16_386),
        id_datum(16_384),
    ];
    let column = [
        id_datum(16_384),
        Datum::Int4(1),
        text("a"),
        id_datum(1700),
        Datum::Int4(-1),
        Datum::Bool(true),
        text("1 + 2"),
    ];
    let index = [
        id_datum(16_384),
        id_datum(16_386),
        text("i"),
        Datum::Bool(true),
        Datum::Bool(false),
        text("0"),
    ];
    let search = [
        id_datum(16_384),
        id_datum(16_387),
        text("s"),
        text("gin"),
        text("tsvector_ops"),
        text("1"),
        text("fastupdate=off"),
        id_datum(3748),
    ];
    let check = [
        id_datum(16_384),
        id_datum(16_388),
        text("c"),
        text("a > 0"),
        Datum::Bool(true),
        Datum::Bool(false),
    ];
    let sequence = [
        id_datum(16_384),
        id_datum(16_389),
        text("public"),
        text("q"),
        Datum::Int4(1),
        text("d"),
        id_datum(23),
        Datum::Int8(1),
        Datum::Int8(2),
        Datum::Int8(-3),
        Datum::Int8(4),
        Datum::Int8(5),
        Datum::Bool(true),
        id_datum(16_390),
    ];
    let state = [id_datum(16_390), Datum::Int8(9), Datum::Bool(true)];
    let rows: Vec<String> = [
        (&RELATIONS, &name[..]),
        (&TABLES, &table),
        (&COLUMNS, &column),
        (&INDEXES, &index),
        (&VERSION, &[Datum::Int4(1), Datum::Int4(FORMAT)]),
        (&DATABASES, &[text("d"), id_datum(7)]),
        (&ANCHORS, &[id_datum(7), id_datum(3)]),
        (&PLACES, &[id_datum(16_384), id_datum(2)]),
        (&SEARCHES, &search),
        (&CHECKS, &check),
        (&SEQUENCES, &sequence),
        (&STATES, &state),
        (&USES, &[id_datum(16_389), id_datum(16_384), id_datum(1)]),
    ]
    .iter()
    .map(|(t, r)| {
        let (k, v) = (t.key(7, r).unwrap(), t.value(r).unwrap());
        format!("{} {}", hex(&k), hex(&v))
    })
    .collect();
    assert_eq!(
        rows,
        [
            "00000000000000070000000100000000017075626c696300016900 040000060000007075626\
             c6963010000006902400000000000000040000000000000",
            "00000000000000070000000200000000018000000000004000 0800000040000000000000000\
             60000007075626c6963010000007402000000014000000000000006000000745f706b6579030\
             00000312c30",
            "000000000000000700000003000000000180000000000040000180000001 070000004000000\
             0000000010000000100000061a406000000000000ffffffff010500000031202b2032",
            "00000000000000070000000400000000018000000000004000018000000000004002 0600000\
             0400000000000000240000000000000010000006901000100000030",
            "000000000000000700000005000000000180000001 0200000100000002000000",
            "00000000000000070000000600000000016400 02000001000000640700000000000000",
            "00000000000000070000000700000000018000000000000007 0200000700000000000000\
             0300000000000000",
            "00000000000000070000000800000000018000000000004000 0200000040000000000000020000\
             0000000000",
            "00000000000000070000000900000000018000000000004000018000000000004003 080000\
             0040000000000000034000000000000001000000730300000067696e0c00000074737665637\
             46f725f6f707301000000310e000000666173747570646174653d6f6666a40e000000000000",
            "00000000000000070000000a00000000018000000000004000018000000000004004 0600000\
             040000000000000044000000000000001000000630500000061203e20300100",
            "00000000000000070000000b00000000018000000000004000018000000000004005 0e00000\
             000400000000000000540000000000000060000007075626c696301000000710100000001000\
             00064170000000000000001000000000000000200000000000000fdffffffffffffff0400000\
             0000000000500000000000000010640000000000000",
            "00000000000000070000000c00000000018000000000004006 0300000640000000000000090\
             000000000000001",
            "00000000000000070000000d0000000001800000000000400501800000000000400001800000\
             0000000001 030000054000000000000000400000000000000100000000000000",
        ]
    );
}

#[test]
fn an_index_keeps_the_classes_of_its_columns() {
    let index = |classes| pscale_sql::IndexDef {
        id: 1,
        name: "i".into(),
        columns: vec![2, 0],
        classes,
        unique: false,
        moved: 0,
    };
    let read = |stored: &Datum| Cursor::new(vec![stored.clone()]).keys(3);
    let plain = keys(&index(Vec::new()));
    assert_eq!(plain, text("2,0"));
    assert_eq!(read(&plain).unwrap(), (vec![2, 0], vec![None, None]));
    let some = vec![None, Some("text_pattern_ops")];
    let stored = keys(&index(some.clone()));
    assert_eq!(stored, text("2,0 text_pattern_ops"));
    assert_eq!(read(&stored).unwrap(), (vec![2, 0], some));
    for damaged in ["3", "", "0 ", "0 nope", "x"] {
        assert!(read(&text(damaged)).is_err(), "{damaged}");
    }
}

/// Two under one id would read each other's rows. Changes made side by side have taken the same one.
#[test]
fn no_two_system_tables_have_one_id() {
    let ids = { include_str!("../stored.rs").lines() }
        .filter_map(|l| l.trim().strip_prefix("id: ")?.strip_suffix(','))
        .filter(|id| *id != "u32")
        .map(|id| id.parse::<u32>().unwrap());
    let mut seen = BTreeSet::new();
    for id in ids {
        assert!(seen.insert(id), "{id} is there twice");
    }
    assert!(seen.len() > 20, "{seen:?}");
}
