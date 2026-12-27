//! Fragments of plans (decision OQ-108): the part of a query that reads tables which are divided alike, run at
//! each node for the groups that it leads.

mod run;
mod said;
mod split;
#[cfg(test)]
mod tests;

pub use run::Ran;
pub(crate) use run::Runner;
pub(crate) use said::How;
pub(crate) use split::pieces;
