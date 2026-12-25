//! How many rows the tables of a statement have, which orders its joins. The catalog is asked when
//! a statement that reads several tables is planned, and again when its plan is used later: one
//! made for tables of other sizes is made anew.

use std::sync::Arc;

use super::Bound;
use crate::bind::Statement;
use crate::catalog::{Catalog, TableDef};
use crate::ir::{Expr, Rel};

/// A table that has so many times the rows it had, or had so many times those it has, may ask for
/// another plan.
const MUCH: f64 = 4.0;

/// The tables that a statement joins and the rows they were taken to have, `None` where the catalog
/// could not tell. Empty for a statement of one table.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Sizes(Vec<(Arc<TableDef>, Option<f64>)>);

/// Adds the tables that `rel` reads to `out`, those of subqueries too, each as often as it is read.
pub(crate) fn tables(rel: &Rel, out: &mut Vec<Arc<TableDef>>) {
    rel.walk(&mut |r| {
        if let Rel::Scan { table, .. } = r {
            out.push(Arc::clone(table));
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
        let mut read = Vec::new();
        let rel = self.stmt.rel();
        tables(rel, &mut read);
        if read.len() < 2 && !matches!(rel, Rel::With { .. }) {
            return;
        }
        read.sort_by_key(|t| t.id);
        read.dedup_by_key(|t| t.id);
        let rows = |t: Arc<TableDef>| (catalog.rows(&t), t);
        self.sizes = Sizes(read.into_iter().map(rows).map(|(n, t)| (t, n)).collect());
    }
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
        size_of_val(&self.0[..])
    }
}

impl Statement {
    /// The relation that it reads.
    pub(crate) fn rel(&self) -> &Rel {
        let (Statement::Select { rel, .. }
        | Statement::Insert { source: rel, .. }
        | Statement::Update { source: rel, .. }
        | Statement::Delete { source: rel, .. }) = self;
        rel
    }

    /// The table that it writes.
    pub(crate) fn target(&self) -> Option<&Arc<TableDef>> {
        match self {
            Statement::Select { .. } => None,
            Statement::Insert { table, .. }
            | Statement::Update { table, .. }
            | Statement::Delete { table, .. } => Some(table),
        }
    }
}
