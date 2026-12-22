//! Join order. Each tree of inner joins is flattened into its base relations and the conjuncts
//! of its conditions, then rebuilt in the cheapest order under a cost model shaped like
//! Postgres's: dynamic programming over subsets (`join_search_one_level`) up to
//! [`DP_LIMIT`] relations, greedy beyond (as GEQO stands in for it). A split whose sides no
//! conjunct connects is a cross product, considered only when no connected split exists.
//! Outer, semi and anti joins are not reordered; their inputs are.

use crate::ir::{ColId, Expr, JoinKind, Rel};
use crate::pgcat::pg;

/// The most relations planned by dynamic programming.
pub(crate) const DP_LIMIT: usize = 8;

/// The most relations one inner-join tree is reordered over: relation sets are `u64` masks.
/// A larger tree keeps its written shape, and its subtrees are reordered within themselves.
pub(crate) const REORDER_LIMIT: usize = 64;

/// The relations of the inner-join tree `r`.
fn leaves(r: &Rel) -> usize {
    match r {
        Rel::Join {
            kind: JoinKind::Inner,
            left,
            right,
            ..
        } => leaves(left) + leaves(right),
        _ => 1,
    }
}

/// Postgres's defaults where nothing better is known (`selfuncs.h`).
const DEFAULT_ROWS: f64 = 1000.0;
const DEFAULT_EQ_SEL: f64 = 0.005;
const DEFAULT_INEQ_SEL: f64 = 1.0 / 3.0;
const DEFAULT_NUM_DISTINCT: f64 = 200.0;

/// A join group: base relations and the conjuncts over them.
struct Group {
    rels: Vec<Rel>,
    rows: Vec<f64>,
    conds: Vec<Cond>,
}

struct Cond {
    expr: Expr,
    /// The relations it reads, as a bit set.
    rels: u64,
    sel: f64,
}

/// A planned subset: estimated rows, total cost, and its tree.
#[derive(Clone)]
pub(crate) enum Tree {
    Leaf(usize),
    Join(Box<Tree>, Box<Tree>),
}

#[derive(Clone)]
pub(crate) struct Best {
    pub rows: f64,
    pub cost: f64,
    pub tree: Tree,
}

/// Estimated rows of `r`.
pub(crate) fn rows(r: &Rel) -> f64 {
    match r {
        Rel::Scan { table, .. } => table.rows.filter(|n| *n >= 0.0).unwrap_or(DEFAULT_ROWS),
        Rel::Values { rows, .. } => rows.len() as f64,
        Rel::Filter { input, pred } => rows(input) * selectivity(pred, input),
        Rel::Project { input, .. } | Rel::Sort { input, .. } => rows(input),
        Rel::Limit { input, .. } => rows(input),
        Rel::Aggregate { input, groups, .. } => {
            if groups.is_empty() {
                1.0
            } else {
                rows(input).min(DEFAULT_NUM_DISTINCT)
            }
        }
        Rel::Join {
            kind,
            left,
            right,
            on,
        } => {
            let (l, r) = (rows(left), rows(right));
            let sel = on
                .as_ref()
                .map_or(1.0, |e| join_selectivity(e, left, right));
            match kind {
                JoinKind::Inner => l * r * sel,
                JoinKind::Left => (l * r * sel).max(l),
                JoinKind::Right => (l * r * sel).max(r),
                JoinKind::Full => (l * r * sel).max(l + r),
                JoinKind::Semi | JoinKind::Anti => l * 0.5,
            }
        }
    }
}

fn is_eq(oid: crate::types::Oid) -> bool {
    let pg = pg();
    pg.op_by_oid
        .get(&oid)
        .is_some_and(|&i| pg.operators[i].name == "=")
}

fn is_ineq(oid: crate::types::Oid) -> bool {
    let pg = pg();
    pg.op_by_oid
        .get(&oid)
        .is_some_and(|&i| matches!(pg.operators[i].name, "<" | "<=" | ">" | ">="))
}

/// Distinct values of column `id` produced by `r`, from statistics where it reads a table.
fn distinct(id: ColId, r: &Rel) -> f64 {
    let mut found = None;
    r.walk(&mut |n| {
        if let Rel::Scan { table, cols } = n
            && let Some(i) = cols.iter().position(|c| *c == id)
        {
            let total = table.rows.filter(|n| *n > 0.0).unwrap_or(DEFAULT_ROWS);
            let s = table.columns[i].stats.as_ref().map(|s| {
                if s.n_distinct < 0.0 {
                    -s.n_distinct * total
                } else {
                    s.n_distinct
                }
            });
            let unique = table.primary_key.as_deref() == Some(&[i][..]);
            found = Some(if unique {
                total
            } else {
                s.unwrap_or(DEFAULT_NUM_DISTINCT)
            });
        }
    });
    found.unwrap_or(DEFAULT_NUM_DISTINCT).max(1.0)
}

/// The fraction of `r`'s rows `pred` keeps.
fn selectivity(pred: &Expr, r: &Rel) -> f64 {
    match pred {
        Expr::And(v) => v.iter().map(|e| selectivity(e, r)).product(),
        Expr::Or(v) => 1.0 - v.iter().map(|e| 1.0 - selectivity(e, r)).product::<f64>(),
        Expr::Not(e) => 1.0 - selectivity(e, r),
        Expr::Op { oid, args, .. } if is_eq(*oid) => match args.as_slice() {
            [Expr::Col { id, .. }, v] | [v, Expr::Col { id, .. }] if v.is_constant() => {
                1.0 / distinct(*id, r)
            }
            _ => DEFAULT_EQ_SEL,
        },
        Expr::Op { oid, .. } if is_ineq(*oid) => DEFAULT_INEQ_SEL,
        Expr::IsNull { negated: false, .. } => DEFAULT_EQ_SEL,
        _ => 0.5,
    }
}

/// The fraction of the cross product of `l` and `r` that `e` keeps.
fn join_selectivity(e: &Expr, l: &Rel, r: &Rel) -> f64 {
    match e {
        Expr::And(v) => v.iter().map(|e| join_selectivity(e, l, r)).product(),
        Expr::Op { oid, args, .. } if is_eq(*oid) => match args.as_slice() {
            [Expr::Col { id: a, .. }, Expr::Col { id: b, .. }] => {
                let nd = |id: ColId| {
                    let (dl, dr) = (distinct(id, l), distinct(id, r));
                    if has_col(l, id) { dl } else { dr }
                };
                1.0 / nd(*a).max(nd(*b))
            }
            _ => DEFAULT_EQ_SEL,
        },
        Expr::Op { oid, .. } if is_ineq(*oid) => DEFAULT_INEQ_SEL,
        _ => 0.5,
    }
}

fn has_col(r: &Rel, id: ColId) -> bool {
    r.output().iter().any(|(c, _)| *c == id)
}

impl Group {
    /// The cost of joining two planned subsets: a hash join when a conjunct equates them,
    /// otherwise a nested loop.
    fn join(&self, a: &Best, sa: u64, b: &Best, sb: u64) -> Best {
        let s = sa | sb;
        let mut sel = 1.0;
        let mut hashable = false;
        for c in &self.conds {
            if c.rels & s == c.rels && c.rels & sa != 0 && c.rels & sb != 0 {
                sel *= c.sel;
                hashable |= matches!(&c.expr, Expr::Op { oid, args, .. }
                    if is_eq(*oid) && args.iter().all(|x| matches!(x, Expr::Col { .. })));
            }
        }
        let rows = (a.rows * b.rows * sel).max(1.0);
        // The build side is the right one: the smaller.
        let (l, r) = if a.rows >= b.rows { (a, b) } else { (b, a) };
        let work = if hashable {
            l.rows + 1.5 * r.rows
        } else {
            l.rows * r.rows
        };
        Best {
            rows,
            cost: l.cost + r.cost + work + rows,
            tree: Tree::Join(Box::new(l.tree.clone()), Box::new(r.tree.clone())),
        }
    }

    fn connected(&self, sa: u64, sb: u64) -> bool {
        self.conds
            .iter()
            .any(|c| c.rels & sa != 0 && c.rels & sb != 0 && c.rels & !(sa | sb) == 0)
    }

    fn leaf(&self, i: usize) -> Best {
        Best {
            rows: self.rows[i].max(1.0),
            cost: self.rows[i],
            tree: Tree::Leaf(i),
        }
    }

    /// The cheapest tree over all relations by dynamic programming over subsets.
    pub(crate) fn dp(&self) -> Best {
        let n = self.rels.len();
        let full = (1u64 << n) - 1;
        let mut best: Vec<Option<Best>> = vec![None; 1 << n];
        for i in 0..n {
            best[1 << i] = Some(self.leaf(i));
        }
        for s in 1..=full {
            if s.count_ones() < 2 {
                continue;
            }
            for cross in [false, true] {
                let mut a = (s - 1) & s;
                while a > 0 {
                    let b = s & !a;
                    // Each split once: `a` holds the lowest relation.
                    if a & (s & s.wrapping_neg()) != 0
                        && (cross || self.connected(a, b))
                        && let (Some(x), Some(y)) = (&best[a as usize], &best[b as usize])
                    {
                        let j = self.join(x, a, y, b);
                        if best[s as usize].as_ref().is_none_or(|c| j.cost < c.cost) {
                            best[s as usize] = Some(j);
                        }
                    }
                    a = (a - 1) & s;
                }
                if best[s as usize].is_some() {
                    break;
                }
            }
        }
        best[full as usize].clone().unwrap_or_else(|| self.leaf(0))
    }

    /// Greedy: start from the smallest relation, then repeatedly join the relation that makes
    /// the cheapest join, preferring connected ones.
    pub(crate) fn greedy(&self) -> Best {
        let n = self.rels.len();
        let start = (0..n)
            .min_by(|&a, &b| self.rows[a].total_cmp(&self.rows[b]))
            .unwrap_or(0);
        let mut cur = self.leaf(start);
        let mut set = 1u64 << start;
        while set.count_ones() < n as u32 {
            let pick = |cross: bool| {
                (0..n)
                    .filter(|&i| set & (1 << i) == 0)
                    .filter(|&i| cross || self.connected(set, 1 << i))
                    .map(|i| (i, self.join(&cur, set, &self.leaf(i), 1 << i)))
                    .min_by(|a, b| a.1.cost.total_cmp(&b.1.cost))
            };
            let Some((i, j)) = pick(false).or_else(|| pick(true)) else {
                break;
            };
            cur = j;
            set |= 1 << i;
        }
        cur
    }

    /// A left-deep tree in the given order.
    fn forced(&self, order: &[usize]) -> Best {
        let mut cur = self.leaf(order[0]);
        let mut set = 1u64 << order[0];
        for &i in &order[1..] {
            let mut j = self.join(&cur, set, &self.leaf(i), 1 << i);
            j.tree = Tree::Join(Box::new(cur.tree.clone()), Box::new(Tree::Leaf(i)));
            cur = j;
            set |= 1 << i;
        }
        cur
    }
}

fn flatten(r: Rel, rels: &mut Vec<Rel>, conds: &mut Vec<Expr>) {
    match r {
        Rel::Join {
            kind: JoinKind::Inner,
            left,
            right,
            on,
        } => {
            flatten(*left, rels, conds);
            flatten(*right, rels, conds);
            if let Some(on) = on {
                match on {
                    Expr::And(v) => conds.extend(v),
                    e => conds.push(e),
                }
            }
        }
        r => rels.push(order(r, None)),
    }
}

fn group(rels: Vec<Rel>, exprs: Vec<Expr>) -> Group {
    let cols: Vec<Vec<ColId>> = rels
        .iter()
        .map(|r| r.output().into_iter().map(|(id, _)| id).collect())
        .collect();
    let rows = rels.iter().map(rows).collect();
    let conds = exprs
        .into_iter()
        .map(|expr| {
            let mut read = Vec::new();
            expr.columns(&mut read);
            let mut set = 0u64;
            for (i, c) in cols.iter().enumerate() {
                if read.iter().any(|x| c.contains(x)) {
                    set |= 1 << i;
                }
            }
            let sel = match set.count_ones() {
                2 => {
                    let mut idx = (0..cols.len()).filter(|i| set & (1 << i) != 0);
                    let (a, b) = (idx.next().unwrap_or(0), idx.next().unwrap_or(0));
                    join_selectivity(&expr, &rels[a], &rels[b])
                }
                _ => 0.5,
            };
            Cond {
                expr,
                rels: set,
                sel,
            }
        })
        .collect();
    Group { rels, rows, conds }
}

/// Builds the join tree, each conjunct at the lowest join that reads all it reads.
fn rebuild(tree: &Tree, rels: &mut [Option<Rel>], conds: &mut Vec<Cond>) -> (Rel, u64) {
    match tree {
        Tree::Leaf(i) => (
            rels[*i].take().unwrap_or(Rel::Values {
                rows: Vec::new(),
                cols: Vec::new(),
            }),
            1 << i,
        ),
        Tree::Join(a, b) => {
            let (l, sl) = rebuild(a, rels, conds);
            let (r, sr) = rebuild(b, rels, conds);
            let s = sl | sr;
            let (here, rest): (Vec<Cond>, Vec<Cond>) = std::mem::take(conds)
                .into_iter()
                .partition(|c| c.rels & !s == 0);
            *conds = rest;
            let mut on: Vec<Expr> = here.into_iter().map(|c| c.expr).collect();
            (
                Rel::Join {
                    kind: JoinKind::Inner,
                    left: Box::new(l),
                    right: Box::new(r),
                    on: match on.len() {
                        0 => None,
                        1 => on.pop(),
                        _ => Some(Expr::And(on)),
                    },
                },
                s,
            )
        }
    }
}

/// Reorders every inner-join tree in `r`; `force` fixes the order of a tree with exactly that
/// many relations (plan forcing in tests).
pub(crate) fn order(r: Rel, force: Option<&[usize]>) -> Rel {
    match r {
        Rel::Join {
            kind: JoinKind::Inner,
            ..
        } if leaves(&r) <= REORDER_LIMIT => {
            let (mut rels, mut exprs) = (Vec::new(), Vec::new());
            flatten(r, &mut rels, &mut exprs);
            // Inputs were ordered while flattening, without forcing.
            let g = group(rels, exprs);
            let n = g.rels.len();
            let best = match force {
                Some(o) if o.len() == n => g.forced(o),
                _ if n <= DP_LIMIT => g.dp(),
                _ => g.greedy(),
            };
            let mut slots: Vec<Option<Rel>> = g.rels.into_iter().map(Some).collect();
            let mut conds = g.conds;
            let (out, _) = rebuild(&best.tree, &mut slots, &mut conds);
            // The top join reads every relation, so every conjunct found a place.
            debug_assert!(conds.is_empty());
            out
        }
        mut r => {
            for i in r.inputs_mut() {
                let taken = std::mem::replace(
                    i,
                    Rel::Values {
                        rows: Vec::new(),
                        cols: Vec::new(),
                    },
                );
                *i = order(taken, force);
            }
            r
        }
    }
}

#[cfg(test)]
pub(crate) fn test_group(rows: &[f64], edges: &[(usize, usize, f64)]) -> (Best, Best, f64) {
    use crate::ir::Expr;
    let rels = rows
        .iter()
        .map(|_| Rel::Values {
            rows: Vec::new(),
            cols: Vec::new(),
        })
        .collect();
    let g = Group {
        rels,
        rows: rows.to_vec(),
        conds: edges
            .iter()
            .map(|&(a, b, sel)| Cond {
                expr: Expr::And(Vec::new()),
                rels: (1 << a) | (1 << b),
                sel,
            })
            .collect(),
    };
    let brute = brute(&g, (1u64 << rows.len()) - 1);
    (g.dp(), g.greedy(), brute)
}

/// The cheapest cost over every bushy tree, by exhaustive recursion, connected splits first.
#[cfg(test)]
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

#[cfg(test)]
#[path = "joinorder_tests.rs"]
mod tests;
