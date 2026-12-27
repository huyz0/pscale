//! How many rows the tables of a statement have, which orders its joins. The catalog is asked when
//! a statement that reads several tables is planned, and again when its plan is used later: one
//! made for tables of other sizes is made anew.

use std::sync::Arc;

use super::Bound;
use super::program::MET_ROWS;
use crate::catalog::{Catalog, TableDef};
use crate::ir::{Expr, Rel};

/// A table that has so many times the rows it had, or had so many times those it has, may ask for
/// another plan.
const MUCH: f64 = 4.0;

/// The tables that a statement joins and the rows they were taken to have, `None` where the catalog
/// could not tell. Empty for a statement of one table.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Sizes(Vec<(Arc<TableDef>, Option<f64>)>);

/// Adds the tables that `rel` reads to `out`, those of subqueries and of writes in a `WITH` too, each as often as it is read.
pub(crate) fn tables(rel: &Rel, out: &mut Vec<Arc<TableDef>>) {
    rel.walk(&mut |r| {
        match r {
            Rel::Scan { table, .. } if table.id != MET_ROWS => out.push(Arc::clone(table)),
            Rel::Write(w, _) => out.extend(w.table().cloned()),
            _ => {}
        }
        r.each_expr(|e| {
            e.visit(&mut |e| {
                if let Expr::Subquery { rel: sub, .. } = e {
                    tables(sub, out);
                }
            });
        });
    });
}

impl Bound {
    /// Asks `catalog` for the rows of its tables, if they may be joined.
    pub(crate) fn measure(&mut self, catalog: &dyn Catalog) {
        let [Some(rel), _] = self.stmt.sources() else {
            return;
        };
        let mut read = Vec::new();
        tables(rel, &mut read);
        if read.len() < 2 && !matches!(rel, Rel::With { .. }) {
            return;
        }
        let joins = read.len() > 1;
        read.sort_by_key(|t| t.id);
        read.dedup_by_key(|t| t.id);
        let rows = |t: Arc<TableDef>| (catalog.rows(&t), t);
        self.history = catalog.history().filter(|_| joins);
        self.sizes = Sizes(read.into_iter().map(rows).map(|(n, t)| (t, n)).collect());
    }
}

/// The bytes of what the rows of `tables` lack, which a plan may keep after the catalog has let it go. A
/// catalog that others share has none of that in what it gives.
pub(crate) fn lacked<'t>(tables: impl Iterator<Item = &'t Arc<TableDef>>) -> usize {
    tables.flat_map(|t| &t.short).map(|s| s.growth()).sum()
}

impl Sizes {
    /// Whether one of the tables has many times the rows it had, or few of them, or its rows are
    /// known only now.
    pub(crate) fn have_changed(&self, catalog: &dyn Catalog) -> bool {
        self.0.iter().any(|(t, then)| {
            let Some(now) = catalog.rows(t).map(|n| n.max(1.0)) else {
                return false;
            };
            then.is_none_or(|n| now > MUCH * n.max(1.0) || n > MUCH * now)
        })
    }

    /// Whether a plan for these is one for tables as large as `other`, which are the same tables.
    pub(crate) fn are_like(&self, other: &Sizes) -> bool {
        self.0.len() == other.0.len() && { self.0.iter().zip(&other.0) }.all(|((_, a), (_, b))| {
            match (a, b) {
                (Some(a), Some(b)) => {
                    let (a, b) = (a.max(1.0), b.max(1.0));
                    a <= MUCH * b && b <= MUCH * a
                }
                (a, b) => a.is_none() && b.is_none(),
            }
        })
    }

    /// Writes them to the tables that `rel` reads.
    pub(super) fn note(&self, rel: &mut Rel) {
        if self.0.is_empty() {
            return;
        }
        if let Rel::Scan { table, .. } = rel
            && let Some((_, Some(rows))) = self.0.iter().find(|(t, _)| t.id == table.id)
        {
            Arc::make_mut(table).rows = Some(*rows);
        }
        rel.inputs_mut().for_each(|r| self.note(r));
    }

    /// A rough size in bytes.
    pub(crate) fn bytes(&self) -> usize {
        size_of_val(&self.0[..]) + lacked(self.0.iter().map(|(t, _)| t))
    }
}
