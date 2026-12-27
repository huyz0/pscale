//! Helpers shared by the integration tests.
#![allow(dead_code)]

pub mod cases;
pub mod crew;
pub mod heard;
pub mod jsons;
pub mod paths;
pub mod pg;
pub mod plans;
pub mod random_plans;
pub mod recorded;

/// Whether a function is one of text search's.
pub fn is_search(f: pscale_exec::expr::Func) -> bool {
    use pscale_exec::types::TypeKind::{self, Regconfig, Tsquery, Tsvector};
    let own = |k: TypeKind| matches!(k.element().unwrap_or(k), Regconfig | Tsquery | Tsvector);
    own(f.ret().kind) || f.args().iter().any(|k| own(*k)) || f.name().starts_with("ts_")
}
