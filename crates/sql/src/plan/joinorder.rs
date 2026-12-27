//! Join order. Each tree of inner joins is flattened into its base relations and the conjuncts
//! of its conditions, then rebuilt in the cheapest order under a cost model shaped like
//! Postgres's: dynamic programming over subsets (`join_search_one_level`) up to
//! [`DP_LIMIT`] relations, greedy beyond (as GEQO stands in for it). A split whose sides no
//! conjunct connects is a cross product, considered only when no connected split exists, and priced by the
//! rows that its sides have if their filters keep all, unless these were counted (OQ-120).
//! Outer, semi and anti joins are not reordered; their inputs are.

use std::cell::RefCell;

use super::estimate::{join_selectivity, most, rows};
use super::joincond::{Cond, columns, reads, sides};
use super::joincost::{self, Way};
use super::jointree::{Tree, rebuild};
use crate::feedback::{Counted, Notes};
use crate::ir::{ColId, Expr, JoinKind, Rel};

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

/// A join group: base relations and the conjuncts over them.
struct Group<'a> {
    rels: Vec<Rel>,
    rows: Vec<f64>,
    /// The rows of each if its filter keeps all: one where a unique index says so.
    most: Vec<f64>,
    /// Those whose rows were counted.
    told: u64,
    conds: Vec<Cond>,
    /// What was counted when queries ran.
    counted: Option<RefCell<Counted<'a>>>,
    /// How the relations are reached; empty while nothing is known of their rows.
    ways: Vec<Way>,
    /// Sets of relations that gave so many times the rows that their parts and conditions tell.
    times: Vec<(u64, f64)>,
}

/// A planned subset: estimated rows, total cost, and its tree.
#[derive(Clone)]
pub(crate) struct Best {
    pub rows: f64,
    /// Its rows if the filters of its relations keep all.
    pub most: f64,
    /// Whether `rows` was counted.
    pub counted: bool,
    pub cost: f64,
    pub tree: Tree,
}

impl Group<'_> {
    /// Looks up what is known, before any set is joined.
    fn look_up(&mut self) {
        let Some(counted) = self.counted.as_mut().map(RefCell::get_mut) else {
            return;
        };
        if counted.is_new() {
            return;
        }
        let n = self.rels.len();
        let mut any = false;
        for i in 0..n {
            let rows = counted.rows(1 << i, &self.rows);
            any |= rows.is_some();
            self.told |= u64::from(rows.is_some()) << i;
            self.rows[i] = rows.unwrap_or(self.rows[i]);
        }
        if any {
            self.ways = self.rels.iter().map(Way::of).collect();
            // With so many rows a unique column has as many values.
            for c in &mut self.conds {
                let one = |col: &ColId| self.ways.iter().find_map(|w| w.values(*col));
                let most = c.cols.iter().flatten().filter_map(one).reduce(f64::max);
                c.sel = most.map_or(c.sel, |n| c.sel.min(1.0 / n));
            }
        }
        // All sets, or the pairs of a group of many; those of fewer relations first.
        let mut sets: Vec<u64> = match n {
            0..=DP_LIMIT => (1..1u64 << n).filter(|s| s.count_ones() > 1).collect(),
            _ => { 0..n }
                .flat_map(|a| (0..a).map(move |b| 1 << a | 1 << b))
                .collect(),
        };
        sets.sort_by_key(|s| s.count_ones());
        for s in sets {
            let one = 1 << s.trailing_zeros();
            if (n > DP_LIMIT && !self.connected(one, s & !one)) || self.known(s).is_none() {
                continue;
            }
            let (known, told) = (self.known(s).unwrap_or(1.0), self.told(s));
            self.times.push((s, known.max(1.0) / told.max(1.0)));
        }
    }

    /// The rows that `s` gave.
    fn known(&self, s: u64) -> Option<f64> {
        self.counted.as_ref()?.borrow_mut().rows(s, &self.rows)
    }

    /// The rows of `s` by its relations, conditions and the sets known in it.
    fn told(&self, s: u64) -> f64 {
        let all = |rels: u64| rels & !s == 0;
        let rels = (0..self.rels.len()).filter(|i| s & (1 << i) != 0);
        let rows: f64 = rels.map(|i| self.rows[i].max(1.0)).product();
        let conds = self.conds.iter().filter(|c| all(c.rels));
        let conds = conds.filter(|c| c.rels.count_ones() > 1);
        let times = self.times.iter().filter(|(k, _)| all(*k));
        rows * conds.map(|c| c.sel).product::<f64>() * times.map(|(_, t)| t).product::<f64>()
    }

    /// Notes what the plan of `tree` is made for, and returns its relations and rows.
    fn note(&self, tree: &Tree) -> (u64, f64) {
        let (set, rows) = match tree {
            Tree::Leaf(i) => (1 << i, self.rows[*i]),
            Tree::Join(a, b) => {
                let ((sa, a), (sb, b)) = (self.note(a), self.note(b));
                let sel = self.kept(sa, sb).0;
                (sa | sb, self.given((a.max(1.0), sa), (b.max(1.0), sb), sel))
            }
        };
        if let Some(c) = &self.counted {
            c.borrow_mut().takes(set, rows, &self.rows);
        }
        (set, rows)
    }

    /// What the conditions between two subsets keep of all pairs, and whether one equates them.
    fn kept(&self, sa: u64, sb: u64) -> (f64, bool) {
        let s = sa | sb;
        let mut sel = 1.0;
        let mut hashable = false;
        for c in &self.conds {
            if c.rels & s == c.rels && c.rels & sa != 0 && c.rels & sb != 0 {
                sel *= c.sel;
                hashable |= c.sides.is_some_and(|(l, r)| {
                    let within = |x: u64, y: u64| l & !x == 0 && r & !y == 0;
                    within(sa, sb) || within(sb, sa)
                });
            }
        }
        for (k, times) in &self.times {
            if k & !s == 0 && k & sa != 0 && k & sb != 0 {
                sel *= times;
            }
        }
        (sel, hashable)
    }

    /// The rows of two joined subsets, whose conditions keep `sel` of all pairs.
    fn given(&self, a: (f64, u64), b: (f64, u64), sel: f64) -> f64 {
        let known = (!self.times.is_empty()).then(|| self.known(a.1 | b.1));
        let rows = known.flatten().unwrap_or_else(|| self.of_pairs(a, b, sel));
        rows.max(1.0)
    }

    /// The same by the rows of both and `sel` alone.
    fn of_pairs(&self, (a, sa): (f64, u64), (b, sb): (f64, u64), sel: f64) -> f64 {
        let one = |of: u64, to: u64| {
            let way = self.ways.get(of.trailing_zeros() as usize);
            let way = way.filter(|_| of.is_power_of_two());
            way.is_some_and(|w| w.has_one(&self.keys(of, to).0))
        };
        let mut rows = a * b * sel;
        // Each row has one partner at most where a unique index is on what joins them.
        if one(sa, sb) {
            rows = rows.min(b);
        }
        if one(sb, sa) {
            rows = rows.min(a);
        }
        rows
    }

    /// The cost of joining two planned subsets: a hash join when a conjunct equates them,
    /// otherwise a nested loop.
    fn join(&self, a: &Best, sa: u64, b: &Best, sb: u64) -> Best {
        let (sel, hashable) = self.kept(sa, sb);
        let rows = self.given((a.rows, sa), (b.rows, sb), sel);
        let most = self.of_pairs((a.most, sa), (b.most, sb), sel).max(rows);
        // Of a pair of counted sides the rows are the product; what conditions keep has to be counted too.
        let counted =
            a.counted && b.counted && (!self.connected(sa, sb) || self.known(sa | sb).is_some());
        let pairs = joincost::pairs((a.rows, b.rows), a.most * b.most, a.counted && b.counted);
        // The build side is the right one: the smaller.
        let (l, r) = if a.rows >= b.rows { (a, b) } else { (b, a) };
        if !self.ways.is_empty() {
            let read = |(x, sx): (&Best, u64), (y, sy): (&Best, u64)| {
                let i = sx.trailing_zeros() as usize;
                let way = self
                    .ways
                    .get(i)
                    .filter(|_| sx.is_power_of_two() && hashable)?;
                let (by, sel) = self.keys(sx, sy);
                way.by_key(&by, (y.rows, x.rows), (rows, sel))
            };
            // Which side is looked up by the other's keys, and what both take then.
            let found = [((a, sa), (b, sb)), ((b, sb), (a, sa))].into_iter();
            let found = found.filter_map(|(x, y)| Some((read(x, y)? + y.0.cost, x, y)));
            let found = found.min_by(|x, y| x.0.total_cmp(&y.0));
            let found = found.filter(|f| f.0 < a.cost + b.cost);
            let (cost, probed, l, r) = match found {
                None => (a.cost + b.cost, l.rows, l, r),
                // The left side is read first if either may be looked up.
                Some((cost, (x, sx), (y, sy))) => {
                    let way = |s: u64| self.ways.get(s.trailing_zeros() as usize);
                    let other = way(sy).filter(|_| sy.is_power_of_two());
                    let left = way(sx).is_some_and(|w| w.goes_left(other));
                    let (l, r) = if left { (x, y) } else { (y, x) };
                    (cost, y.rows.max(rows), l, r)
                }
            };
            return Best {
                rows,
                most,
                counted,
                cost: cost
                    + match hashable {
                        true => joincost::joined(probed, r.rows, rows),
                        false => joincost::paired(pairs, rows),
                    },
                tree: Tree::Join(Box::new(l.tree.clone()), Box::new(r.tree.clone())),
            };
        }
        let work = if hashable {
            l.rows + 1.5 * r.rows
        } else {
            pairs
        };
        Best {
            rows,
            most,
            counted,
            cost: l.cost + r.cost + work + rows,
            tree: Tree::Join(Box::new(l.tree.clone()), Box::new(r.tree.clone())),
        }
    }

    /// The columns of relation `of` that equalities join to `to`, and what these keep of all pairs.
    fn keys(&self, of: u64, to: u64) -> (Vec<ColId>, f64) {
        let col = |c: &Cond| match c.sides? {
            (l, r) if l == of && r & !to == 0 => Some((c.cols[0]?, c.sel)),
            (l, r) if r == of && l & !to == 0 => Some((c.cols[1]?, c.sel)),
            _ => None,
        };
        let cols = self.conds.iter().filter_map(col);
        cols.fold((Vec::new(), 1.0), |(mut cols, sel), (c, s)| {
            cols.push(c);
            (cols, sel * s)
        })
    }

    fn connected(&self, sa: u64, sb: u64) -> bool {
        self.conds
            .iter()
            .any(|c| c.rels & sa != 0 && c.rels & sb != 0 && c.rels & !(sa | sb) == 0)
    }

    fn leaf(&self, i: usize) -> Best {
        Best {
            rows: self.rows[i].max(1.0),
            most: self.most[i].max(self.rows[i]).max(1.0),
            counted: self.told & (1 << i) != 0,
            cost: { self.ways.get(i) }.map_or(self.rows[i], |w| w.alone(self.rows[i])),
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

fn flatten(
    r: Rel,
    rels: &mut Vec<Rel>,
    conds: &mut Vec<Expr>,
    counted: &mut Option<Counted<'_>>,
    notes: Option<&Notes>,
) {
    match r {
        Rel::Join {
            kind: JoinKind::Inner,
            left,
            right,
            on,
        } => {
            flatten(*left, rels, conds, counted, notes);
            flatten(*right, rels, conds, counted, notes);
            if let Some(on) = on {
                match on {
                    Expr::And(v) => conds.extend(v),
                    e => conds.push(e),
                }
            }
        }
        r => {
            counted.iter_mut().for_each(|c| c.leaf(&r));
            rels.push(order(r, None, notes));
        }
    }
}

fn group<'a>(rels: Vec<Rel>, exprs: Vec<Expr>, mut counted: Option<Counted<'a>>) -> Group<'a> {
    let cols: Vec<Vec<ColId>> = rels
        .iter()
        .map(|r| r.output().into_iter().map(|(id, _)| id).collect())
        .collect();
    let rows = rels.iter().map(rows).collect();
    let most = |r| match Way::of(r).has_one(&[]) {
        true => 1.0,
        false => most(r),
    };
    let most = rels.iter().map(most).collect();
    let conds = exprs
        .into_iter()
        .map(|expr| {
            let set = reads(&expr, &cols);
            counted.iter_mut().for_each(|c| c.cond(&expr, set));
            let sel = match set.count_ones() {
                2 => {
                    let mut idx = (0..cols.len()).filter(|i| set & (1 << i) != 0);
                    let (a, b) = (idx.next().unwrap_or(0), idx.next().unwrap_or(0));
                    join_selectivity(&expr, &rels[a], &rels[b])
                }
                _ => 0.5,
            };
            Cond {
                sides: sides(&expr, &cols),
                cols: columns(&expr),
                expr,
                rels: set,
                sel,
            }
        })
        .collect();
    counted.iter_mut().for_each(Counted::ready);
    let mut group = Group {
        rels,
        rows,
        most,
        told: 0,
        conds,
        counted: counted.map(RefCell::new),
        ways: Vec::new(),
        times: Vec::new(),
    };
    group.look_up();
    group
}

/// Reorders every inner-join tree in `r`; `force` fixes the order of a tree with exactly that
/// many relations (plan forcing in tests). `notes` tell what was counted of its parts, and are told
/// which of them the plan has.
pub(crate) fn order(r: Rel, force: Option<&[usize]>, notes: Option<&Notes>) -> Rel {
    match r {
        Rel::Join {
            kind: JoinKind::Inner,
            ..
        } if leaves(&r) <= REORDER_LIMIT => {
            let (mut rels, mut exprs) = (Vec::new(), Vec::new());
            let mut counted = notes.map(Counted::new);
            flatten(r, &mut rels, &mut exprs, &mut counted, notes);
            // Inputs were ordered while flattening, without forcing.
            let g = group(rels, exprs, counted);
            let n = g.rels.len();
            let best = match force {
                Some(o) if o.len() == n => g.forced(o),
                _ if n <= DP_LIMIT => g.dp(),
                _ => g.greedy(),
            };
            if g.counted.is_some() {
                g.note(&best.tree);
            }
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
                *i = order(taken, force, notes);
            }
            r
        }
    }
}

#[cfg(test)]
#[path = "joinorder_tests.rs"]
pub(crate) mod tests;
