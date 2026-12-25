//! What a statement ranks a column's texts by: one row with the words it asks for and how many of the
//! texts have them. An index that has the texts counts them, else each is read.

use std::sync::Arc;

use pscale_text::parser::Watch;
use pscale_text::ranking::{Asked, Counts, Found, Ranking as By};

use super::few::table;
use super::{BoxedOp, Context, Operator};
use crate::batch::{Batch, Column};
use crate::error::Result;
use crate::expr::Expr;
use crate::func::search::{Guard, utf8};
use crate::memory::MemoryBudget;
use crate::plan::{PhysicalPlan, RankRef, TableRef};
use crate::scalar::eval::{Env, eval_row};
use crate::scalar::search::{Configuration, config};
use crate::types::{Datum, Schema, SqlType};

/// [`PhysicalPlan::Ranking`].
pub struct Ranking {
    texts: BoxedOp,
    table: Option<TableRef>,
    by: RankRef,
    query: Expr,
    schema: Arc<Schema>,
    budget: MemoryBudget,
    done: bool,
}

impl Ranking {
    pub(crate) fn new(
        (texts, plan): (BoxedOp, &PhysicalPlan),
        (by, query): (RankRef, Expr),
        schema: Arc<Schema>,
        budget: &MemoryBudget,
    ) -> Ranking {
        Ranking {
            texts,
            table: table(plan).cloned(),
            by,
            query,
            schema,
            budget: budget.clone(),
            done: false,
        }
    }

    fn ranking(&mut self, cx: &Context<'_>) -> Result<Datum> {
        let query = eval_row(&self.query, &[], &cx.env)?;
        let Some(query) = query.bytes() else {
            return Ok(Datum::Null);
        };
        let env = Env {
            budget: Some(&self.budget),
            ..cx.env
        };
        let configuration = match self.by.config {
            Some(oid) => config(oid.into())?,
            None => env.style.search,
        };
        let mut guard = Guard::new(&env);
        // Its words beside each other and in the ranking.
        guard.hold(2 * query.len())?;
        let asked = Asked::read(configuration, utf8(query)?, &mut guard)?;
        let counted = match (&self.by.index, &self.table) {
            (Some(index), Some(table)) => {
                cx.source.counts(table, index, (configuration, &asked))?
            }
            _ => None,
        };
        let counts = match counted {
            Some(counts) => counts,
            None => count(&mut self.texts, (configuration, &asked), &mut guard, cx)?,
        };
        let by = By::new(configuration, self.by.weighing, asked, counts);
        guard.hold(by.stored_len())?;
        let mut out = Vec::with_capacity(by.stored_len());
        by.write(&mut out);
        Ok(Datum::Bytea(out.into()))
    }
}

/// Reads all `texts`.
fn count(
    texts: &mut BoxedOp,
    of: (Configuration, &Asked),
    guard: &mut Guard<'_>,
    cx: &Context<'_>,
) -> Result<Counts> {
    let mut counts = Counts::new(of.1.words().len());
    let (mut found, mut b) = (Found::default(), Batch::empty());
    while texts.next(cx, &mut b)? {
        let column = &b.columns[0];
        for i in 0..b.rows() {
            let row = b.sel.as_ref().map_or(i, |s| s[i] as usize);
            if column.is_valid(row) {
                found.read(of, utf8(column.values.bytes(row))?, &mut *guard)?;
                counts.add(&found);
            }
        }
    }
    Ok(counts)
}

impl Operator for Ranking {
    fn schema(&self) -> &Arc<Schema> {
        &self.schema
    }

    fn next(&mut self, cx: &Context<'_>, out: &mut Batch) -> Result<bool> {
        if self.done {
            return Ok(false);
        }
        let by = self.ranking(cx)?;
        let column = Column::from_datums(SqlType::BYTEA, &[by])?;
        *out = Batch::new(vec![column], 1);
        self.done = true;
        Ok(true)
    }

    fn rest(&mut self) {
        self.texts.rest();
    }
}
