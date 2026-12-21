//! Values one at a time: Postgres's input and output functions, `numeric`,
//! dates, and the row-at-a-time evaluator that is the kernels' twin.

pub mod datetime;
mod dt_decode;
mod dt_fields;
mod dt_parse;
mod dt_tables;
pub mod eval;
pub mod init;
pub mod like;
pub mod numeric;
mod numeric_in;
pub mod ops;
pub mod text;
