//! The tree that a group of joined relations is planned as, and its joins.

use super::joincond::Cond;
use crate::ir::{Expr, JoinKind, Rel};

/// A relation by its number, or two trees joined.
#[derive(Clone)]
pub(crate) enum Tree {
    Leaf(usize),
    Join(Box<Tree>, Box<Tree>),
}

/// Builds the join tree, each conjunct at the lowest join that reads all it reads.
pub(super) fn rebuild(tree: &Tree, rels: &mut [Option<Rel>], conds: &mut Vec<Cond>) -> (Rel, u64) {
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
