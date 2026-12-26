//! The vectorized executor (OQ-53).
//!
//! [`plan::PhysicalPlan`] is what `pscale-sql`'s planner lowers to; its
//! expressions are [`expr::Expr`] and its types [`types::SqlType`], each
//! with Postgres 17's OID and typmod.

pub mod arrays;
pub mod batch;
mod bitmap;
pub mod divide;
pub mod error;
pub mod eval;
pub mod expr;
pub mod func;
pub mod interrupt;
pub mod memory;
pub mod ops;
pub mod plan;
pub mod row;
mod rows;
pub mod scalar;
pub mod sets;
pub mod testgen;
pub mod types;

pub use error::{ExecError, Result, SqlState};

#[cfg(test)]
mod tests;
