//! Expressions put in place of columns. A column that stands twice in one doubles what it stands for,
//! so a few nested queries or views could make one of any size, and as deep as all of them together.

use super::{ArrayForm, ColId, Expr, Rel};
use crate::plan::generic::for_each_rel_expr;

/// How deep an expression gets at most by what is put in it, and how many nodes it gets more at once: a
/// statement may write some more levels (`MAX_DEPTH`).
const MOST: usize = 8_000;

impl Expr {
    /// The number of its nodes, those of subqueries among them, or `most` if there are more.
    pub(crate) fn nodes(&self, most: usize) -> usize {
        let mut n = 1;
        for c in self.children() {
            if n >= most {
                return most;
            }
            n += c.nodes(most - n);
        }
        if let Expr::Subquery { rel, .. } = self {
            nodes_of(rel, &mut n, most);
        }
        n.min(most)
    }

    /// How many levels it has, those of subqueries among them.
    fn levels(&self) -> usize {
        let mut most = self.children().map(Expr::levels).max().unwrap_or(0);
        if let Expr::Subquery { rel, .. } = self {
            rel.walk(&mut |r| r.each_expr(|e| most = most.max(e.levels())));
        }
        most + 1
    }

    /// [`put`](Self::put), with what one expression may take of what the statement has left, `room`.
    pub(crate) fn put_within<'a>(
        &mut self,
        column: &impl Fn(ColId) -> Result<Option<&'a Expr>, ()>,
        room: &mut usize,
    ) -> bool {
        let own = MOST.saturating_sub(self.levels()).min(*room);
        let mut left = own;
        let all = self.put(column, &mut left);
        if all {
            *room -= own - left;
        }
        all
    }

    /// Puts what `column` says in place of each column, which takes its nodes from `room`. False, and
    /// `self` is spoilt, if there is not as much or `column` does not know one (`Err`; `Ok(None)`
    /// leaves the column).
    pub(crate) fn put<'a>(
        &mut self,
        column: &impl Fn(ColId) -> Result<Option<&'a Expr>, ()>,
        room: &mut usize,
    ) -> bool {
        if let Expr::Col { id, .. } = self {
            return match column(*id) {
                Ok(Some(value)) => {
                    // One node is there already.
                    let more = value.nodes(room.saturating_add(2)) - 1;
                    let fits = more <= *room;
                    if fits {
                        *room -= more;
                        *self = value.clone();
                    }
                    fits
                }
                Ok(None) => true,
                Err(()) => false,
            };
        }
        if !(self.children_mut().into_iter()).all(|c| c.put(column, room)) {
            return false;
        }
        self.read_field();
        let Expr::Subquery {
            rel, correlated, ..
        } = self
        else {
            return true;
        };
        let mut all = true;
        for_each_rel_expr(rel, &mut |e| all = all && e.put(column, room));
        if *correlated {
            // A column may have become a constant.
            let mut outer = Vec::new();
            rel.free_columns(&mut outer);
            *correlated = !outer.is_empty();
        }
        all
    }

    /// A field of what is made of fields is that one.
    fn read_field(&mut self) {
        if let Expr::Array {
            form: ArrayForm::Field(at, _),
            args,
            ..
        } = self
            && let [
                Expr::Array {
                    form: ArrayForm::Row { guarded, .. },
                    args,
                    ..
                },
            ] = &mut args[..]
        {
            *self = args.swap_remove(*at + usize::from(*guarded));
        }
    }
}

fn nodes_of(rel: &Rel, n: &mut usize, most: usize) {
    rel.walk(&mut |r| {
        *n += 1;
        r.each_expr(|e| *n += e.nodes(most.saturating_sub(*n)));
    });
}
