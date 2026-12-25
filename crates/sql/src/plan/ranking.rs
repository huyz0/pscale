//! What texts are ranked by, as a plan.

use pscale_exec::plan::PhysicalPlan as P;

use super::build::{Builder, Built};
use super::lower::Lowerer;
use crate::error::{SqlError, SqlResult};
use crate::ir::Rel;

impl Builder<'_> {
    /// The plan of `rel`, a [`Rel::Ranking`], over the texts alone.
    pub(super) fn ranking(&mut self, rel: &Rel) -> SqlResult<Built> {
        let Rel::Ranking {
            input,
            column,
            by,
            query,
            out,
        } = rel
        else {
            return Err(SqlError::internal("no texts to rank by"));
        };
        let b = self.rel(input)?;
        if b.layout != [*column] {
            return Err(SqlError::internal("texts are ranked without their column"));
        }
        Ok(Built {
            plan: P::Ranking {
                input: Box::new(b.plan),
                by: by.clone(),
                query: Lowerer { layout: &[] }.expr(query)?,
            },
            layout: vec![*out],
        })
    }
}
