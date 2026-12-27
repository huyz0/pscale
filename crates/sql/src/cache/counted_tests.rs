//! What a plan is made for when some of its pieces were counted, against numbers worked out by hand. The
//! tables have a thousand rows, and two columns that are equal keep 1 in 200 of all pairs by guesses.

use super::learned_tests::{Session, joined, scan, tell};
use super::*;

const XY: &str = "select * from x, y where xb = yb and xc < 5 and yc < 7";
const YZ: &str = "select * from y, z where ya < zb and yc < 7";

/// Counts 100 rows of `x`, 50 of `y`, 1,000 of `z`, and those of their joins.
fn counts(s: &mut Session, xy: u64, yz: u64) {
    let hit = s.plan(XY);
    tell(&hit, |tables| match tables {
        [0] => scan(100),
        [1] => scan(50),
        _ => joined(xy),
    });
    let hit = s.plan(YZ);
    tell(&hit, |tables| match tables {
        [0] => scan(50),
        [1] => scan(1_000),
        _ => joined(yz),
    });
}

/// The rows that each piece of the plan of `sql` is made for, by the names of its tables, and whether
/// these were counted.
fn pieces(s: &mut Session, sql: &str) -> Vec<(String, f64, bool)> {
    // One that was made before is not asked for.
    s.cache = PlanCache::new(1 << 20);
    let plan = s.plan(sql).plan;
    let learn = plan.generic.learn.as_ref().expect("a join");
    let id = |t: &str| s.db.table("public", t).unwrap().id;
    let name = |of: u32| ["x", "y", "z"].into_iter().find(|t| id(t) == of);
    let all = learn.parts().iter().map(|p| {
        let tables = p.tables.iter().map(|t| name(t.0).unwrap());
        (tables.collect(), p.rows, p.counted)
    });
    all.collect()
}

fn of(pieces: &[(String, f64, bool)], tables: &str) -> (f64, bool) {
    let p = pieces.iter().find(|p| p.0 == tables);
    let p = p.unwrap_or_else(|| panic!("{tables}: {pieces:?}"));
    (p.1, p.2)
}

fn near(got: f64, want: f64) {
    assert!((got / want - 1.0).abs() < 1e-3, "{got} want {want}");
}

#[test]
fn a_set_that_never_ran_is_told_by_those_within_it() {
    let sql = "select * from x, y, z where xb = yb and ya < zb and xc < 5 and yc < 7";
    let mut s = Session::new();
    let none = pieces(&mut s, sql);
    // A third of each table, and so on: nothing is known.
    near(of(&none, "x").0, 1e3 / 3.0);
    near(of(&none, "xyz").0, 1e6 / 9.0 / 200.0 * 1e3 / 3.0);
    assert!(none.iter().all(|p| !p.2));
    // Guessed are 100 * 50 / 200 = 25 pairs, and 50 * 1,000 / 3 = 16,667.
    counts(&mut s, 300, 5_000);
    let some = pieces(&mut s, sql);
    for (t, rows) in [("x", 100.0), ("y", 50.0), ("z", 1_000.0), ("yz", 5_000.0)] {
        near(of(&some, t).0, rows);
        assert!(of(&some, t).1, "{t}");
    }
    // Of 25 * 1,000 / 3 twelve times as many, and three in ten of these.
    let (rows, counted) = of(&some, "xyz");
    near(rows, 25.0 * 1_000.0 / 3.0 * 12.0 * 0.3);
    assert!(!counted);
}

#[test]
fn also_among_more_relations_than_all_sets_are_looked_at_of() {
    let more = "x a, x b, x c, y d, y e, z f";
    let conds = "a.xb < x.xb and b.xb < x.xb and c.xb < x.xb and d.yb < y.yb and e.yb < y.yb and f.zb < z.zb";
    let sql = format!(
        "select * from {more}, x, y, z where {conds} \
         and x.xb = y.yb and y.ya < z.zb and x.xc < 5 and y.yc < 7"
    );
    let whole = |xy, yz| {
        let mut s = Session::new();
        counts(&mut s, xy, yz);
        let pieces = pieces(&mut s, &sql);
        let most = pieces.iter().max_by_key(|p| p.0.len()).unwrap();
        assert_eq!(most.0.len(), 9);
        most.1
    };
    let rows = 25.0 * 1_000.0 / 3.0 * (1e3f64 / 3.0).powi(6);
    near(whole(300, 5_000), rows * 12.0 * 0.3);
    near(whole(600, 5_000), rows * 24.0 * 0.3);
    near(whole(300, 10_000), rows * 12.0 * 0.6);
}

#[test]
fn a_unique_column_has_one_partner_at_most() {
    let mut s = Session::new();
    // One row of `y` for each of `x`, whatever is guessed of the share: `z` is not known.
    counts(&mut s, 300, 5_000);
    let sql = "select * from x, z where xb = za and xc < 5";
    near(of(&pieces(&mut s, sql), "xz").0, 100.0);
    let sql = "select * from x, z where za = xb and xc < 5 and xb = zb";
    near(of(&pieces(&mut s, sql), "xz").0, 1.0);
    // The key of `z` alone is not told by its other column.
    let sql = "select * from x, z where zb = xb and xc < 5";
    near(of(&pieces(&mut s, sql), "xz").0, 100.0 * 1_000.0 / 200.0);
}

#[test]
fn pieces_know_the_places_of_their_relations() {
    let mut s = Session::new();
    counts(&mut s, 300, 5_000);
    let sql = "select * from x, y, z where xb = yb and ya < zb and xc < 5 and yc < 7";
    let plan = s.plan(sql).plan;
    let parts = plan.generic.learn.as_ref().unwrap().parts();
    for p in parts.iter().filter(|p| !p.piece.leaf) {
        let leaves = p.leaves.iter().map(|i| &parts[*i]);
        assert!(leaves.clone().all(|l| l.piece.leaf));
        let scans = leaves.clone().fold(0, |all, l| all | l.piece.scans);
        assert_eq!((scans, leaves.count()), (p.piece.scans, p.tables.len()));
    }
}

#[test]
fn also_where_two_joins_are_joined() {
    let mut s = Session::new();
    counts(&mut s, 300, 5_000);
    let sql = "select * from x, y, z, x w where x.xa = ya and za = w.xa and x.xb < w.xb";
    let plan = s.plan(sql).plan;
    let parts = plan.generic.learn.as_ref().unwrap().parts();
    let pairs: Vec<_> = parts.iter().filter(|p| p.tables.len() == 2).collect();
    assert_eq!(pairs.len(), 2, "each pair first");
    for p in pairs {
        let leaves = p.leaves.iter().map(|i| parts[*i].piece.scans);
        assert_eq!(leaves.clone().count(), 2);
        assert_eq!(leaves.fold(0, |all, s| all | s), p.piece.scans);
    }
}

#[test]
fn a_set_of_three_that_ran_tells_of_four() {
    let three = "select * from x, y, z where xb = yb and ya < zb and xc < 5 and yc < 7";
    let four = "select * from x, y, z, z w where xb = yb and ya < z.zb and xc < 5 and yc < 7 \
                and z.zc = w.zc";
    let whole = |rows: Option<u64>| {
        let mut s = Session::new();
        counts(&mut s, 300, 5_000);
        let hit = s.plan(three);
        tell(&hit, |tables| match tables {
            [0] => scan(100),
            [1] => scan(50),
            [2] => scan(1_000),
            [_, _, _] => rows.and_then(joined),
            _ => None,
        });
        let pieces = pieces(&mut s, four);
        let most = pieces.iter().max_by_key(|p| p.0.len()).unwrap();
        assert_eq!(most.0.len(), 4);
        most.1
    };
    // Of the pairs alone 30,000, and each has five partners in `w`.
    near(whole(None), 150_000.0);
    near(whole(Some(900_000)), 4_500_000.0);
    near(whole(Some(3_000)), 15_000.0);
}

#[test]
fn a_unique_column_that_is_no_key_has_as_many_values_as_rows() {
    // Three that ran tell of four, however these are split.
    let three = "select * from x, y, z where xb = yb and yc = zc and ya < 9";
    let four = "select * from x, y, z, x w where x.xb = yb and yc = zc and ya < 9 and z.zb = w.xb";
    let mut s = Session::new();
    let index = "create unique index on z (zc)";
    s.db.of.apply_ddl(index).unwrap();
    s.key.catalog_version = s.db.version();
    let hit = s.plan(three);
    tell(&hit, |tables| match tables {
        [_] => scan(1_000),
        [_, _, _] => joined(5_000),
        _ => None,
    });
    let pieces = pieces(&mut s, four);
    let (_, rows, _) = pieces.iter().max_by_key(|p| p.0.len()).unwrap();
    near(*rows, 5_000.0 * 1_000.0 / 200.0);
    // Of `y` and `z` alone nothing ran: one partner for each row.
    for p in pieces.iter().filter(|p| p.0 == "yz") {
        near(p.1, 1_000.0);
    }
}
