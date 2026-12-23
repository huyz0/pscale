//! A scan that reads some fields only of the documents in a column.

use std::sync::Arc;

use super::{Reader, Rows, Scan};
use crate::batch::Column;
use crate::error::Result;
use crate::expr::Expr;
use crate::ops::fields::of_column;
use crate::row::{Decoder, Fields, Late};
use crate::scalar::eval::{Env, eval_row};
use crate::types::TypeKind;

/// The fields read of the documents in some of a table's columns.
#[derive(Clone, Debug, Default)]
pub(super) struct Read {
    /// What names those that the scan's reader reads, by the table's column.
    pub(super) above: Vec<(usize, Vec<Expr>)>,
    /// By the table's column.
    pub(super) of: Vec<Option<Arc<Fields>>>,
    /// A name was not computed yet. Most likely the filter or the reader computes it with the first
    /// batch, so it is asked for once more after that.
    pub(super) late: bool,
}

impl Scan {
    /// Plans the decoding of `capacity` rows at a time.
    pub(super) fn plan(&mut self, capacity: usize, env: &Env<'_>) -> Result<()> {
        self.cols = self
            .table
            .columns
            .iter()
            .zip(&self.wanted)
            .map(|(f, w)| Column::with_capacity(f.ty, if *w { capacity } else { 0 }))
            .collect::<Result<_>>()?;
        let columns = &Arc::clone(&self.table).columns;
        self.reader = Some(match self.rows {
            Rows::One(_) => Reader::One(Decoder::new(columns, &self.wanted)?),
            _ => Reader::Many(Box::new(self.late(env))),
        });
        Ok(())
    }

    /// What reads many rows.
    pub(super) fn late(&mut self, env: &Env<'_>) -> Late {
        let again = self.read.late;
        self.plan_fields(env);
        self.read.late &= !again;
        self.many()
    }

    /// The same, with the fields known.
    pub(super) fn many(&self) -> Late {
        let columns = &self.table.columns;
        Late::new(columns, &self.wanted, &self.tested, &self.read.of)
    }

    /// Finds which fields the filter and the reader read of each column.
    fn plan_fields(&mut self, env: &Env<'_>) {
        self.read.late = false;
        self.read.of.clear();
        for at in 0..self.table.columns.len() {
            let jsonb = self.table.columns[at].ty.kind == TypeKind::Jsonb;
            let of = (jsonb && self.wanted[at]).then(|| self.fields_of(at, env));
            self.read.of.push(of.flatten());
        }
    }

    fn fields_of(&mut self, at: usize, env: &Env<'_>) -> Option<Arc<Fields>> {
        let above = match self.projection.contains(&at) {
            true => &self.read.above.iter().find(|(c, _)| *c == at)?.1[..],
            false => &[],
        };
        let own = of_column(&self.filter, at)?;
        let mut values = Vec::with_capacity(above.len() + own.len());
        for name in above.iter().chain(&own) {
            if let Expr::InitRef { index, .. } = name
                && !env.init.ready(*index)
            {
                self.read.late = true;
                return None;
            }
            // Whoever reads the field says what is wrong with its name.
            values.push(eval_row(name, &[], env).ok()?);
        }
        Fields::new(&values).map(Arc::new)
    }
}
