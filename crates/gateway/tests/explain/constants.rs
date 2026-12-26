//! Joins whose columns are bound to constants, in the keys that they look rows up by.

use super::{ROWS, plan, tables};

/// A cached plan, which has its values from elsewhere, reads the same.
#[test]
fn a_join_looks_rows_up_by_its_keys_among_those_with_a_value() {
    let (_server, mut c) = tables();
    for sql in [
        "create table o (w int, id int, c int, primary key (w, id))",
        "create table l (w int, o int, n int, note int unique, primary key (w, o, n))",
        "create index o_c on o (w, c)",
        "insert into o select w, g, g % 100 from generate_series(1, 3) w, generate_series(1, 500) g",
        "insert into l select w, g, n, w * 10000 + g * 10 + n from generate_series(1, 3) w, \
         generate_series(1, 500) g, generate_series(1, 4) n",
    ] {
        let a = c.query(sql);
        assert!(a[0].starts_with("done"), "{a:?}");
    }
    let of = |on: &str| {
        format!("select o.id, l.n from o join l on l.o = o.id{on} where o.w = 2 and c = 7")
    };
    // The first of them says it of `l`; the others say it, too, or say it of `l` alone.
    for sql in [
        of(" and l.w = o.w"),
        of(" and l.w = o.w and l.w = 2"),
        of(" and l.w = 2"),
    ] {
        let ran = [
            "  ->  Index Scan using l_pkey on l (actual rows=20 loops=1)",
            "        Index Cond: ((w = 2) AND (o = o.id))",
            "  ->  Hash (actual rows=5 loops=1)",
            "        ->  Index Scan using o_c on o (actual rows=5 loops=1)",
            "              Index Cond: ((w = 2) AND (c = 7))",
        ];
        assert_eq!(plan(&mut c, &format!("{ROWS} {sql}"))[2..], ran, "{sql}");
        for _ in 0..3 {
            assert_eq!(
                c.query(&sql)
                    .iter()
                    .filter(|l| l.starts_with("row "))
                    .count(),
                20
            );
        }
    }
    // The join's column alone finds one row: the value is tested of that.
    let sql = "select o.id from (values (20011), (10011), (5)) v (k) join l on note = k join o on o.id = l.o \
               where l.w = 2 and o.w = 1";
    let ran = plan(&mut c, &format!("{ROWS} {sql}"));
    let scan = ran
        .iter()
        .position(|r| r.contains("l_note_key on l (actual rows=1 "));
    let scan = scan.unwrap_or_else(|| panic!("{ran:#?}"));
    let told: Vec<&str> = ran[scan + 1..scan + 4].iter().map(|l| l.trim()).collect();
    let want = [
        "Index Cond: (note = \"*VALUES*\".column1)",
        "Filter: (w = 2)",
        "Rows Removed by Filter: 1",
    ];
    assert_eq!(told, want);
}
