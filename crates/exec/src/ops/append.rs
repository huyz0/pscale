//! `UNION ALL`: the rows of each input after those of the one before. An input is not asked for a
//! row before the one before it has ended.

use std::collections::VecDeque;
use std::sync::Arc;

use super::{BoxedOp, Context, Cut, Operator};
use crate::batch::Batch;
use crate::error::{ExecError, Result, SqlState};
use crate::expr::Expr;
use crate::plan::SortKey;
use crate::types::{Field, Schema};

/// The rows of several inputs, one input after the other.
pub struct Append {
    /// Those not read to their end, the first of them being read.
    inputs: VecDeque<BoxedOp>,
    /// Those that were, if they are to be read again.
    ended: Option<Vec<BoxedOp>>,
    schema: Arc<Schema>,
}

impl Append {
    /// The rows of `inputs`, whose columns have the types of `schema`; `again` if they may be read
    /// again.
    pub fn new(inputs: Vec<BoxedOp>, schema: impl Into<Arc<Schema>>, again: bool) -> Append {
        Append {
            inputs: inputs.into(),
            ended: again.then(Vec::new),
            schema: schema.into(),
        }
    }
}

impl Operator for Append {
    fn schema(&self) -> &Arc<Schema> {
        &self.schema
    }

    fn next(&mut self, cx: &Context<'_>, out: &mut Batch) -> Result<bool> {
        while let Some(input) = self.inputs.front_mut() {
            if input.next(cx, out)? {
                return Ok(true);
            }
            // What it kept goes back to the budget before the next begins.
            let ended = self.inputs.pop_front();
            if let Some(all) = &mut self.ended {
                all.extend(ended);
            }
        }
        Ok(false)
    }

    fn rest(&mut self) {
        if let Some(input) = self.inputs.front_mut() {
            input.rest();
        }
    }

    fn again(&mut self) -> bool {
        let Some(ended) = &mut self.ended else {
            return false;
        };
        // What was read last goes to the front first.
        while let Some(op) = ended.pop() {
            self.inputs.push_front(op);
        }
        self.inputs.iter_mut().all(|i| i.again())
    }

    fn expect(&mut self, rows: usize) {
        self.inputs.iter_mut().for_each(|i| i.expect(rows));
    }

    fn all(&mut self) {
        self.inputs.iter_mut().for_each(|i| i.all());
    }

    fn bound(&mut self, rows: u64) {
        self.inputs.iter_mut().for_each(|i| i.bound(rows));
    }

    fn cut(&mut self, cut: Cut) {
        self.inputs.iter_mut().for_each(|i| i.cut(cut.clone()));
    }

    fn first(&mut self, keys: &[SortKey], rows: u64) {
        self.inputs.iter_mut().for_each(|i| i.first(keys, rows));
    }

    fn fields(&mut self, column: usize, names: Vec<Expr>) {
        let inputs = self.inputs.iter_mut();
        inputs.for_each(|i| i.fields(column, names.clone()));
    }
}

/// Fails unless each of `inputs` has columns of the types of `schema`.
pub(super) fn fits<'a>(inputs: impl Iterator<Item = &'a [Field]>, schema: &[Field]) -> Result<()> {
    let same = |(a, b): (&Field, &Field)| a.ty.same_kind(b.ty);
    for i in inputs {
        if i.len() != schema.len() || !i.iter().zip(schema).all(same) {
            return Err(ExecError::new(
                SqlState::DatatypeMismatch,
                "the inputs of an append differ",
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "told_tests.rs"]
mod tests;
