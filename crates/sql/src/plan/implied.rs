//! Conditions that others imply: where a join takes only rows with `a = b`, and `a` is a constant in all
//! rows of one side, `b` is that constant in all that is wanted of the other, and may filter that before
//! the join. Postgres has it from its equivalence classes (`generate_base_implied_equalities`,
//! `reconsider_outer_join_clauses`). The join tests its own condition all the same, by whose columns its
//! rows may be found.

use super::estimate::is_eq;
use super::pushdown::push_filter;
use crate::ir::{CastKind, ColId, Expr, JoinKind, Rel};
use crate::pgcat::pg;
use crate::types::{self, Oid, SqlType};

/// That something, a column or what is made of some, equals a constant.
#[derive(Clone, PartialEq)]
struct Fixed {
    what: Expr,
    /// By this operator.
    op: Oid,
    to: Expr,
}

/// Adds the conditions to `rel`, whose filters are as far down as they go.
pub(super) fn imply(mut rel: Rel, room: &mut usize) -> Rel {
    let mut joins = false;
    rel.walk(&mut |r| joins |= matches!(r, Rel::Join { on: Some(_), .. }));
    if joins {
        let told = Vec::new();
        Implied { room, told }.within(&mut rel);
    }
    rel
}

struct Implied<'a> {
    room: &'a mut usize,
    /// What a side of a join was told, and by the equality with which column or expression of the other. The
    /// filter may not show what it was: of a column that is a constant below, nothing is left of it. So
    /// nothing is told twice. True for whichever join has that equality: the column has this value or, above
    /// an outer join, is null, and then the join takes no row.
    told: Vec<(Expr, Fixed)>,
}

/// What has to be true for `e` to be, `e` itself if it is no `AND`.
fn conjuncts(e: &Expr) -> &[Expr] {
    match e {
        Expr::And(v) => v,
        e => std::slice::from_ref(e),
    }
}

/// What `e` is under a type of the same bits.
fn bare(e: &Expr) -> &Expr {
    match e {
        Expr::Cast {
            arg,
            kind: CastKind::Relabel,
            ..
        } => bare(arg),
        e => e,
    }
}

/// The sides of an equality.
fn equality(e: &Expr) -> Option<(Oid, &Expr, &Expr)> {
    match e {
        Expr::Op { oid, args, .. } if is_eq(*oid) => match &args[..] {
            [a, b] => Some((*oid, a, b)),
            _ => None,
        },
        _ => None,
    }
}

/// What `e`, one conjunct of a filter, says is a constant.
fn fixed(e: &Expr) -> Option<Fixed> {
    let (op, a, b) = equality(e)?;
    let of = |what: &Expr, to: &Expr| {
        let fine = to.is_constant() && !what.is_constant() && !e.is_volatile();
        fine.then(|| Fixed {
            what: bare(what).clone(),
            op,
            to: to.clone(),
        })
    };
    // As the operator takes them: that of two types would have to be turned.
    of(a, b).or_else(|| of(b, a).filter(|_| of_one_type(op)))
}

/// Whether both sides of the operator are of one type.
fn of_one_type(op: Oid) -> bool {
    let pg = pg();
    let row = pg.op_by_oid.get(&op).map(|&i| &pg.operators[i]);
    row.is_some_and(|o| o.left == o.right)
}

impl Implied<'_> {
    /// What of the columns of `rel` is a constant in all its rows, after its joins have told their inputs.
    fn within(&mut self, rel: &mut Rel) -> Vec<Fixed> {
        match rel {
            Rel::Filter { input, pred } => {
                if let Rel::Join {
                    kind: JoinKind::Full,
                    left,
                    right,
                    on: Some(on),
                } = &mut **input
                {
                    self.either(conjuncts(pred), (left, right), conjuncts(on));
                }
                let mut all = self.within(input);
                all.extend(conjuncts(pred).iter().filter_map(fixed));
                all
            }
            Rel::Sort { input, .. }
            | Rel::First { input, .. }
            | Rel::Limit { input, .. }
            | Rel::Window { input, .. }
            | Rel::Expand { input, .. }
            | Rel::Lateral { input, .. } => self.within(input),
            Rel::Project { input, exprs } => renamed(&self.within(input), exprs),
            Rel::Aggregate { input, groups, .. } => renamed(&self.within(input), groups),
            Rel::Append { inputs, cols, .. } => {
                let each = inputs.iter_mut().map(|i| {
                    let all = self.within(i);
                    let own = i.output();
                    let own: Vec<ColId> = own.into_iter().map(|(id, _)| id).collect();
                    let of = |f: Fixed| {
                        let Expr::Col { id, .. } = &f.what else {
                            return None;
                        };
                        let (id, ty) = *cols.get(own.iter().position(|c| c == id)?)?;
                        let what = Expr::Col { id, ty };
                        Some(Fixed { what, ..f })
                    };
                    all.into_iter().filter_map(of).collect::<Vec<_>>()
                });
                let all: Vec<_> = each.collect();
                let mut rest = all.into_iter();
                let mut first = rest.next().unwrap_or_default();
                rest.for_each(|r| first.retain(|f| r.contains(f)));
                first
            }
            Rel::Join {
                kind,
                left,
                right,
                on,
            } => {
                let mut l = self.within(left);
                let mut r = self.within(right);
                let parts = on.as_ref().map(conjuncts).unwrap_or_default();
                let (to_left, to_right) = match kind {
                    JoinKind::Inner | JoinKind::Semi => (true, true),
                    JoinKind::Left | JoinKind::Anti => (false, true),
                    JoinKind::Right => (true, false),
                    JoinKind::Full => (false, false),
                };
                // What one side is told it may tell the other.
                loop {
                    let more = to_right && self.tell(right, &l, &mut r, parts)
                        || to_left && self.tell(left, &r, &mut l, parts);
                    if !more {
                        break;
                    }
                }
                match kind {
                    JoinKind::Inner => l.append(&mut r),
                    JoinKind::Left | JoinKind::Semi | JoinKind::Anti => {}
                    JoinKind::Right => l = r,
                    JoinKind::Full => l.clear(),
                }
                l
            }
            rel => {
                rel.inputs_mut().for_each(|i| {
                    self.within(i);
                });
                Vec::new()
            }
        }
    }

    /// Filters both sides of a full join by the constants that `above`, which filters its rows, wants
    /// of its merged columns: where `COALESCE(a, b)` of a condition `a = b` equals one, `a` does and
    /// `b` does, or has no row (`reconsider_full_join_clause`).
    fn either(
        &mut self,
        above: &[Expr],
        (left, right): (&mut Box<Rel>, &mut Box<Rel>),
        on: &[Expr],
    ) {
        let (mut to_left, mut to_right) = (Vec::new(), Vec::new());
        let of = |e: &Expr, rel: &Rel| {
            let (mut cols, its) = (Vec::new(), rel.output());
            e.columns(&mut cols);
            !cols.is_empty() && cols.iter().all(|c| its.iter().any(|(id, _)| id == c))
        };
        for f in above.iter().filter_map(fixed) {
            let Expr::Coalesce { args, .. } = &f.what else {
                continue;
            };
            let [a, b] = &args[..] else { continue };
            if !of(a, left) || !of(b, right) {
                continue;
            }
            let (x, y) = (bare(a), bare(b));
            let same = |(_, l, r): (Oid, &Expr, &Expr)| {
                let (l, r) = (bare(l), bare(r));
                (l, r) == (x, y) || (r, l) == (x, y)
            };
            if of_one_type(f.op) && on.iter().filter_map(equality).any(same) {
                let is = |e: &Expr| says(&f, f.op, e);
                to_left.extend(is(a));
                to_right.extend(is(b));
            }
        }
        let none = || Rel::Values {
            rows: Vec::new(),
            cols: Vec::new(),
        };
        for (rel, to) in [(left, to_left), (right, to_right)] {
            if !to.is_empty() {
                **rel = push_filter(std::mem::replace(&mut **rel, none()), to, self.room);
            }
        }
    }

    /// Filters `rel` by what `other`, the constants of the side that it is joined to by `on`, says of its columns
    /// that are not in `own`, its constants, yet. Whether `own` is more or others now.
    fn tell(&mut self, rel: &mut Rel, other: &[Fixed], own: &mut Vec<Fixed>, on: &[Expr]) -> bool {
        if other.is_empty() && self.told.is_empty() {
            return false;
        }
        let known = own.len();
        let mut new: Vec<Expr> = Vec::new();
        let its: Vec<ColId> = rel.output().into_iter().map(|(id, _)| id).collect();
        for (op, a, b) in on.iter().filter_map(equality) {
            for (a, b) in [(a, b), (b, a)] {
                let (from, to) = (bare(a), bare(b));
                // What is made of columns may fail for rows that the join would not have come to.
                if !matches!(to, Expr::Col { id, .. } if its.contains(id))
                    || own.iter().any(|f| f.what == *to)
                {
                    continue;
                }
                let mut told = self.told.iter();
                if let Some((_, f)) = told.find(|(by, f)| f.what == *to && by == from) {
                    own.push(f.clone());
                    continue;
                }
                let mut of = other.iter().filter(|f| f.what == *from);
                if let Some((e, f)) = of.find_map(|f| says(f, op, b)).and_then(|e| {
                    let f = fixed(&e)?;
                    Some((e, f))
                }) {
                    self.told.push((from.clone(), f.clone()));
                    own.push(f);
                    new.push(e);
                }
            }
        }
        if new.is_empty() {
            return own.len() > known;
        }
        let none = Rel::Values {
            rows: Vec::new(),
            cols: Vec::new(),
        };
        *rel = push_filter(std::mem::replace(rel, none), new, self.room);
        // Below, a join that is told more tells its inputs. What the filters do not show comes from `told` when
        // the join asks again.
        *own = self.within(rel);
        true
    }
}

/// `all` by the names that `exprs` give what they are of.
fn renamed(all: &[Fixed], exprs: &[(ColId, Expr)]) -> Vec<Fixed> {
    let of = |(id, e): &(ColId, Expr)| {
        let what = Expr::Col {
            id: *id,
            ty: e.ty(),
        };
        let from = bare(e).clone();
        let named = all.iter().filter(move |f| f.what == from);
        named.map(move |f| Fixed {
            what: what.clone(),
            ..f.clone()
        })
    };
    exprs.iter().flat_map(of).collect()
}

/// That `b`, equal by `op` to the column of `f`, equals its constant.
fn says(f: &Fixed, op: Oid, b: &Expr) -> Option<Expr> {
    let to = f.to.clone();
    let oid = if f.op == op && of_one_type(op) {
        op
    } else {
        // Integers are equal whatever their sizes are.
        let pg = pg();
        let sizes = [types::INT2, types::INT4, types::INT8];
        let (left, right) = (b.ty().oid, to.ty().oid);
        let fits = |i: &usize| {
            let o = &pg.operators[*i];
            o.left == left && o.right == right && sizes.contains(&left) && sizes.contains(&right)
        };
        let mut all = pg.ops_by_name.get("=")?.iter();
        pg.operators[*all.find(|i| fits(i))?].oid
    };
    Some(Expr::Op {
        oid,
        args: vec![b.clone(), to],
        ty: SqlType::new(types::BOOL),
    })
}
