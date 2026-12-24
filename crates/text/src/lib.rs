//! Postgres 17's text search: how a text is cut into tokens and these become lexemes.

pub mod dictionary;
pub mod parser;
pub mod stem;
