//! The join cost model and the searches over it, checked against hand-computed costs and trees.

use super::{Best, Cond, Group, Tree, Way};
use crate::ir::{Expr, Rel};
use crate::types::SqlType;

const BOOL: SqlType = SqlType::new(16);
const INT4: SqlType = SqlType::new(23);
/// `int4eq` and `int4lt` in `pg_operator`.
const EQ: u32 = 96;
const LT: u32 = 97;

fn col(id: u32) -> Expr {
    Expr::Col { id, ty: INT4 }
}

fn op(oid: u32, a: u32, b: u32) -> Expr {
    Expr::Op {
        oid,
        args: vec![col(a), col(b)],
        ty: BOOL,
    }
}

fn cond(expr: Expr, rels: u64, sel: f64) -> Cond {
    // Column 1 is of the first relation, and so on.
    let sides = super::sides(
        &expr,
        &[vec![1], vec![2], vec![3], vec![4], vec![5], vec![6]],
    );
    Cond {
        expr,
        rels,
        sides,
        cols: [None; 2],
        sel,
    }
}

fn group(rows: &[f64], conds: Vec<Cond>) -> Group<'static> {
    Group {
        rels: rows
            .iter()
            .map(|_| Rel::Values {
                rows: Vec::new(),
                cols: Vec::new(),
            })
            .collect(),
        rows: rows.to_vec(),
        most: rows.to_vec(),
        told: 0,
        conds,
        counted: None,
        ways: Vec::new(),
        times: Vec::new(),
    }
}

/// The tree as text: leaves by index, joins as `(left right)`.
fn shape(t: &Tree) -> String {
    match t {
        Tree::Leaf(i) => i.to_string(),
        Tree::Join(a, b) => format!("({} {})", shape(a), shape(b)),
    }
}

fn check(b: &Best, rows: f64, cost: f64, tree: &str) {
    assert_eq!(shape(&b.tree), tree);
    assert!((b.rows - rows).abs() < 1e-9, "rows {} want {rows}", b.rows);
    assert!((b.cost - cost).abs() < 1e-9, "cost {} want {cost}", b.cost);
}

#[test]
fn a_join_costs_a_hash_or_a_nested_loop_by_its_conditions() {
    let conds = |hash: Expr| {
        vec![
            cond(hash, 0b011, 0.01),
            // Reads one side only, or a relation outside the join: not applied here.
            cond(Expr::And(Vec::new()), 0b001, 0.1),
            cond(Expr::And(Vec::new()), 0b010, 0.1),
            cond(Expr::And(Vec::new()), 0b111, 0.1),
        ]
    };
    let g = group(&[100.0, 10.0, 7.0], conds(op(EQ, 1, 2)));
    let (a, b) = (g.leaf(0), g.leaf(1));
    // Hash join: the larger side probes, the smaller builds, 1.5 per build row.
    let want = 100.0 + 10.0 + (100.0 + 15.0) + 10.0;
    check(&g.join(&a, 0b01, &b, 0b10), 10.0, want, "(0 1)");
    check(&g.join(&b, 0b10, &a, 0b01), 10.0, want, "(0 1)");
    // An equality of expressions hashes too, if each reads one side.
    let eq = |a: Expr, b: Expr| Expr::Op {
        oid: EQ,
        args: vec![a, b],
        ty: BOOL,
    };
    let not = |e: Expr| Expr::Not(Box::new(e));
    let g = group(&[100.0, 10.0, 7.0], conds(eq(not(col(2)), col(1))));
    check(
        &g.join(&g.leaf(0), 0b01, &g.leaf(1), 0b10),
        10.0,
        want,
        "(0 1)",
    );
    // A comparison is joined by a nested loop, and so is an equality with a side that reads both.
    for e in [op(LT, 1, 2), eq(col(1), Expr::And(vec![col(1), col(2)]))] {
        let g = group(&[100.0, 10.0, 7.0], conds(e));
        let want = 100.0 + 10.0 + 100.0 * 10.0 + 10.0;
        check(
            &g.join(&g.leaf(0), 0b01, &g.leaf(1), 0b10),
            10.0,
            want,
            "(0 1)",
        );
    }
    // Without a condition: a cross product, at least one row.
    let g = group(&[0.25, 3.0], Vec::new());
    let leaf = g.leaf(0);
    check(&leaf, 1.0, 0.25, "0");
    check(
        &g.join(&leaf, 0b01, &g.leaf(1), 0b10),
        3.0,
        0.25 + 3.0 + 3.0 + 3.0,
        "(1 0)",
    );
    // Equal sides keep the first on the left.
    let g = group(&[4.0, 4.0], Vec::new());
    check(
        &g.join(&g.leaf(1), 0b10, &g.leaf(0), 0b01),
        16.0,
        4.0 + 4.0 + 16.0 + 16.0,
        "(1 0)",
    );
}

#[test]
fn sides_connect_only_through_a_condition_within_both() {
    let g = group(
        &[1.0; 4],
        vec![
            cond(Expr::And(Vec::new()), 0b0011, 0.5),
            cond(Expr::And(Vec::new()), 0b0100, 0.5),
            cond(Expr::And(Vec::new()), 0b1110, 0.5),
        ],
    );
    for (a, b, want) in [
        (0b0001, 0b0010, true),
        (0b0010, 0b0001, true),
        (0b0001, 0b0100, false),
        (0b0100, 0b1000, false),
        (0b0110, 0b1000, true),
        (0b0010, 0b1100, true),
        (0b0001, 0b1110, true),
        (0b0101, 0b1000, false),
    ] {
        assert_eq!(g.connected(a, b), want, "{a:04b} {b:04b}");
    }
    assert!(!group(&[1.0; 2], Vec::new()).connected(0b01, 0b10));
}

#[test]
fn keys_are_the_columns_that_join_to_the_other_side_alone() {
    let with = |a: u32, b: u32, rels, sel| Cond {
        cols: [Some(a), Some(b)],
        ..cond(op(EQ, a, b), rels, sel)
    };
    // The second is joined to the first and to the third, whichever way that is said.
    let conds = vec![
        with(2, 1, 0b011, 0.1),
        with(3, 2, 0b110, 0.01),
        cond(op(EQ, 2, 4), 0b1010, 0.5),
        cond(op(LT, 1, 2), 0b011, 0.5),
    ];
    let g = group(&[1.0; 4], conds);
    assert_eq!(g.keys(0b010, 0b001), (vec![2], 0.1));
    assert_eq!(g.keys(0b001, 0b010), (vec![1], 0.1));
    assert_eq!(g.keys(0b010, 0b100), (vec![2], 0.01));
    let (both, sel) = g.keys(0b010, 0b101);
    assert!(
        both == [2, 2] && (sel - 0.001).abs() < 1e-12,
        "{both:?} {sel}"
    );
    // Not a column of one relation, and not a key.
    assert_eq!(g.keys(0b110, 0b001), (vec![], 1.0));
    assert_eq!(g.keys(0b010, 0b1000), (vec![], 1.0));
}

/// A chain `0 - 1 - 2` whose middle relation is large: joining the ends first is a cross
/// product, cheaper than either connected join, yet planned only when nothing connects.
fn chain() -> Group<'static> {
    group(
        &[10.0, 1000.0, 20.0],
        vec![
            cond(Expr::And(Vec::new()), 0b011, 0.001),
            cond(Expr::And(Vec::new()), 0b110, 0.001),
        ],
    )
}

#[test]
fn dynamic_programming_prefers_connected_splits_and_the_cheapest() {
    // {0,1}: 10 + 1000 + 10,000 + 10 = 11,020 rows 10; {1,2}: 1000 + 20 + 20,000 + 20 = 21,040.
    // Adding 2 to {0,1}: 11,020 + 20 + 200 + 1 = 11,241; adding 0 to {1,2}: 21,040 + 10 + 200
    // + 1 = 21,251. The cross product {0,2} first is never tried.
    check(&chain().dp(), 1.0, 11_241.0, "(2 (1 0))");
    // Two relations with no condition: the cross product is the only plan.
    check(
        &group(&[2.0, 3.0], Vec::new()).dp(),
        6.0,
        2.0 + 3.0 + 6.0 + 6.0,
        "(1 0)",
    );
    // Ties keep the first split found.
    let g = group(&[5.0, 5.0, 5.0], Vec::new());
    assert_eq!(shape(&g.dp().tree), "((0 2) 1)");
}

#[test]
fn greedy_starts_smallest_and_adds_the_cheapest_connected() {
    check(&chain().greedy(), 1.0, 11_241.0, "(2 (1 0))");
    // The smallest is the start even when it is not the first.
    let g = group(
        &[1000.0, 10.0, 20.0],
        vec![
            cond(Expr::And(Vec::new()), 0b011, 0.001),
            cond(Expr::And(Vec::new()), 0b101, 0.001),
        ],
    );
    check(&g.greedy(), 1.0, 11_241.0, "(2 (0 1))");
    // Nothing connects: the cheapest cross product.
    let g = group(&[30.0, 2.0, 3.0], Vec::new());
    assert_eq!(shape(&g.greedy().tree), "(0 (2 1))");
    // Equal sizes start from the first.
    let g = group(&[4.0, 4.0], Vec::new());
    assert_eq!(shape(&g.greedy().tree), "(0 1)");
}

#[test]
fn a_forced_order_is_left_deep() {
    let g = chain();
    let b = g.forced(&[2, 0, 1]);
    assert_eq!(shape(&b.tree), "((2 0) 1)");
    // {2,0} is a cross product of 200 rows; 1 joins both through each condition.
    let first = 20.0 + 10.0 + 200.0 + 200.0;
    let rows = (200.0f64 * 1000.0 * 0.001 * 0.001).max(1.0);
    check(&b, rows, first + 1000.0 + 200_000.0 + rows, "((2 0) 1)");
}

#[test]
fn a_forced_order_masks_each_join_by_every_relation_so_far() {
    // 0 then 1, then 2 through the condition on {1, 2}: one row, not a cross product.
    let b = chain().forced(&[0, 1, 2]);
    assert_eq!(shape(&b.tree), "((0 1) 2)");
    assert!((b.rows - 1.0).abs() < 1e-9, "{}", b.rows);
}

#[test]
fn each_condition_reads_its_relations_and_estimates_from_their_statistics() {
    use crate::catalog::{Catalog, ColumnStats, MemCatalog};
    let mut c = MemCatalog::new();
    c.apply_ddl("create table t (a int4, b int4); create table u (x int4)")
        .expect("ddl");
    let mut t = (*c.table("public", "t").expect("t")).clone();
    t.rows = Some(10_000.0);
    t.columns[1].stats = Some(ColumnStats {
        null_frac: 0.0,
        n_distinct: 500.0,
    });
    let scan = |table: crate::catalog::TableDef, cols: Vec<u32>| Rel::Scan {
        table: std::sync::Arc::new(table),
        cols,
    };
    let u = (*c.table("public", "u").expect("u")).clone();
    let rels = vec![
        scan(u, vec![1]),
        Rel::Values {
            rows: Vec::new(),
            cols: vec![(5, INT4)],
        },
        scan(t, vec![2, 3]),
    ];
    let g = super::group(
        rels,
        vec![op(EQ, 1, 3), op(LT, 1, 5), op(EQ, 2, 2), op(EQ, 1, 2)],
        None,
    );
    let got: Vec<(u64, f64)> = g.conds.iter().map(|c| (c.rels, c.sel)).collect();
    // t.b's 500 distinct values against u.x's default 200; a has no statistics.
    let want = [
        (0b101, 1.0 / 500.0),
        (0b011, 1.0 / 3.0),
        (0b100, 0.5),
        (0b101, 1.0 / 200.0),
    ];
    assert_eq!(got.len(), want.len());
    for ((rels, sel), (wr, ws)) in got.iter().zip(want) {
        assert_eq!(*rels, wr);
        assert!((sel - ws).abs() < 1e-12, "{sel} want {ws}");
    }
}

/// A table and two others that it refers to, whose filters are guessed to keep one row.
fn star(most: f64) -> Group<'static> {
    let conds = vec![
        cond(op(EQ, 1, 2), 0b011, 0.01),
        cond(op(EQ, 1, 3), 0b101, 0.01),
    ];
    let mut g = group(&[1_000.0, 1.0, 1.0], conds);
    g.most = vec![1_000.0, most, most];
    g
}

#[test]
fn a_pair_of_tables_is_priced_by_what_filters_may_keep() {
    // One row each for sure: the pair costs 1 + 1 + 1 + 1, and joining it 1,000 + 1.5 + 1.
    check(&star(1.0).dp(), 1.0, 2_006.5, "(0 (1 2))");
    // With up to 100 rows each the pair costs 10,003. One after the other: 1,000 + 1 + 1,001.5 + 10, and
    // 1 + 10 + 1.5 + 1 for the other.
    let best = star(100.0).dp();
    check(&best, 1.0, 2_026.0, "((0 2) 1)");
    // Joined to all rows of a filter that keeps all: 1,000 * 100 / 100, and once more.
    assert!((best.most - 1_000.0).abs() < 1e-9, "{}", best.most);
    // Where nothing else joins them, it is made nevertheless.
    let mut g = group(&[1.0, 1.0], Vec::new());
    g.most = vec![100.0, 50.0];
    let pair = g.dp();
    check(&pair, 1.0, 1.0 + 1.0 + 5_000.0 + 1.0, "(0 1)");
    assert!((pair.most - 5_000.0).abs() < 1e-9, "{}", pair.most);
    // Nor is a comparison cheaper than the pairs it looks at, once rows were counted.
    let mut g = group(&[4.0, 2.0], vec![cond(op(LT, 1, 2), 0b11, 0.5)]);
    g.most = vec![100.0, 50.0];
    g.ways = vec![Way::default(), Way::default()];
    let want = 0.01 * 5_000.0 + 0.02 * 4.0;
    check(
        &g.join(&g.leaf(0), 0b01, &g.leaf(1), 0b10),
        4.0,
        want,
        "(0 1)",
    );
}

#[test]
fn a_counted_pair_is_priced_by_its_rows_unless_it_may_grow_large() {
    let mut g = star(100.0);
    // Both sides are counted, or one of them.
    g.told = 0b110;
    check(&g.dp(), 1.0, 2_006.5, "(0 (1 2))");
    g.told = 0b010;
    check(&g.dp(), 1.0, 2_026.0, "((0 2) 1)");
    g.told = 0b110;
    g.most = vec![1_000.0, 2_000.0, 2_000.0];
    assert_eq!(shape(&g.dp().tree), "((0 2) 1)");
    // A pair is as well known as its sides; what a condition keeps is a guess.
    let g = Group {
        told: 0b111,
        ..star(100.0)
    };
    let of = |i: usize| g.leaf(i);
    assert!(g.join(&of(1), 0b010, &of(2), 0b100).counted);
    assert!(!g.join(&of(0), 0b001, &of(1), 0b010).counted);
}

#[test]
fn a_hash_join_of_known_relations_costs_what_it_is_given() {
    let mut g = group(&[100.0, 10.0], vec![cond(op(EQ, 1, 2), 0b11, 0.1)]);
    g.ways = vec![Way::default(), Way::default()];
    g.times = vec![(0b11, 0.5)];
    // 100 * 10 * 0.1 * 0.5 rows, by a way that reads nothing: 0.02 * (100 + 15 + 50).
    check(
        &g.join(&g.leaf(0), 0b01, &g.leaf(1), 0b10),
        50.0,
        3.3,
        "(0 1)",
    );
}

#[test]
fn a_relation_has_one_row_at_most_where_a_unique_index_says_so() {
    let mut c = crate::catalog::MemCatalog::new();
    c.apply_ddl("create table d (id int4 primary key, code int4, k int4)")
        .expect("ddl");
    c.apply_ddl("create index d_code on d (code)").expect("ddl");
    let mut d = (*crate::catalog::Catalog::table(&c, "public", "d").expect("d")).clone();
    d.indexes[0].unique = true;
    c.put(d);
    let most = |pred: &str| {
        let sql = format!("select * from (select * from d where {pred}) x");
        let b = crate::bind_sql(&c, &crate::Settings::default(), &sql, &[]).expect("binds");
        let crate::bind::Statement::Select { mut rel, .. } = b.stmt else {
            panic!("a SELECT")
        };
        while let Rel::Project { input, .. } = rel {
            rel = *input;
        }
        super::group(vec![rel], Vec::new(), None).most[0]
    };
    assert_eq!(most("code = 7"), 1.0);
    assert_eq!(most("k = 1 and id = 7"), 1.0);
    assert_eq!(most("k = 7"), 1_000.0);
    assert_eq!(most("code > 7"), 1_000.0);
}

/// The best tree by dynamic programming, the greedy one, and the cost of the best of all.
pub(crate) fn test_group(rows: &[f64], edges: &[(usize, usize, f64)]) -> (Best, Best, f64) {
    let rels = rows
        .iter()
        .map(|_| Rel::Values {
            rows: Vec::new(),
            cols: Vec::new(),
        })
        .collect();
    let g = Group {
        counted: None,
        ways: Vec::new(),
        times: Vec::new(),
        rels,
        rows: rows.to_vec(),
        most: rows.to_vec(),
        told: 0,
        conds: edges
            .iter()
            .map(|&(a, b, sel)| Cond {
                expr: Expr::And(Vec::new()),
                rels: (1 << a) | (1 << b),
                sides: None,
                cols: [None; 2],
                sel,
            })
            .collect(),
    };
    let brute = brute(&g, (1u64 << rows.len()) - 1);
    (g.dp(), g.greedy(), brute)
}

/// The cheapest cost over every bushy tree, by exhaustive recursion, connected splits first.
fn brute(g: &Group, s: u64) -> f64 {
    fn all(g: &Group, s: u64) -> Vec<Best> {
        if s.count_ones() == 1 {
            return vec![g.leaf(s.trailing_zeros() as usize)];
        }
        let mut out = Vec::new();
        for cross in [false, true] {
            let mut a = (s - 1) & s;
            while a > 0 {
                let b = s & !a;
                if cross || g.connected(a, b) {
                    for x in all(g, a) {
                        for y in all(g, b) {
                            out.push(g.join(&x, a, &y, b));
                        }
                    }
                }
                a = (a - 1) & s;
            }
            if !out.is_empty() {
                break;
            }
        }
        out
    }
    all(g, s)
        .iter()
        .map(|b| b.cost)
        .fold(f64::INFINITY, f64::min)
}
