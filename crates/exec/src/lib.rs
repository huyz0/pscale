//! The vectorized executor (OQ-53).
//!
//! [`plan::PhysicalPlan`] is what `pscale-sql`'s planner lowers to; its
//! expressions are [`expr::Expr`] and its types [`types::SqlType`], each
//! with Postgres 17's OID and typmod.

pub mod error;
pub mod expr;
pub mod plan;
pub mod types;

pub use error::{ExecError, Result, SqlState};

#[cfg(test)]
mod tests;
