//! Search indexes (`USING hnsw`, `ivfflat` and `gin`): what `CREATE INDEX` says of one, checked as
//! Postgres and pgvector check it, and what the catalog keeps.

mod key;
mod options;
pub(crate) mod using;

pub use key::{Key, KeyExpr};
pub(crate) use key::{TO_TSVECTOR, configuration, keep_configurations};
pub use options::Options;
pub use using::Using;

use crate::error::{SqlError, SqlResult, SqlState};
use crate::types::{Oid, SqlType, type_name};

/// How a search index finds its rows. Both of pgvector's methods are the same index here (OQ-63);
/// they differ in what a definition may say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    /// `hnsw`.
    Hnsw,
    /// `ivfflat`.
    Ivfflat,
    /// `gin`, over the lexemes of a text.
    Gin,
}

/// What vectors are ordered by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Metric {
    /// `<->`, the Euclidean distance.
    L2,
    /// `<#>`, the inner product, the largest first.
    InnerProduct,
    /// `<=>`, the cosine distance.
    Cosine,
}

/// What an index has of each row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Holds {
    /// The vector in its column, to find the nearest.
    Vector(Metric),
    /// The lexemes of the `tsvector` in its column, or of the one that `to_tsvector` makes of it under
    /// the configuration with this number.
    Lexemes(Option<Oid>),
}

/// A search index of a table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchIndex {
    /// Its id.
    pub id: u32,
    /// Its name.
    pub name: String,
    /// Its method.
    pub method: Method,
    /// What it has of a row.
    pub holds: Holds,
    /// The indexed columns, by table ordinal.
    pub columns: Vec<usize>,
    /// The storage parameters given.
    pub options: Options,
}

/// pgvector's `HNSW_MAX_DIM` and `IVFFLAT_MAX_DIM`.
const MAX_DIMENSIONS: i32 = 2_000;

/// The most rows that `ef_construction` looks at if none is given, and the neighbours of a row.
const EF_CONSTRUCTION: i32 = 64;
const M: i32 = 16;

const METRICS: [(&str, Metric); 3] = [
    ("vector_l2_ops", Metric::L2),
    ("vector_ip_ops", Metric::InnerProduct),
    ("vector_cosine_ops", Metric::Cosine),
];

fn undefined(message: String) -> SqlError {
    SqlError::new(SqlState::UNDEFINED_OBJECT, message)
}

fn invalid(message: String) -> SqlError {
    SqlError::new(SqlState::INVALID_PARAMETER_VALUE, message)
}

impl Method {
    /// As `USING` names it.
    pub fn name(self) -> &'static str {
        match self {
            Method::Hnsw => "hnsw",
            Method::Ivfflat => "ivfflat",
            Method::Gin => "gin",
        }
    }

    /// The method called `name`.
    pub fn named(name: &str) -> Option<Method> {
        [Method::Hnsw, Method::Ivfflat, Method::Gin]
            .into_iter()
            .find(|m| m.name() == name)
    }
}

impl Metric {
    /// The operator class that stands for it.
    pub const fn class(self) -> &'static str {
        match self {
            Metric::L2 => METRICS[0].0,
            Metric::InnerProduct => METRICS[1].0,
            Metric::Cosine => METRICS[2].0,
        }
    }

    /// The metric of an operator class.
    pub fn of_class(name: &str) -> Option<Metric> {
        METRICS.iter().find(|(n, _)| *n == name).map(|(_, m)| *m)
    }
}

const LEXEMES: &str = "tsvector_ops";

impl Holds {
    /// The operator class that stands for it.
    pub fn class(self) -> &'static str {
        match self {
            Holds::Vector(metric) => metric.class(),
            Holds::Lexemes(_) => LEXEMES,
        }
    }

    /// What an index of the operator class `class` has, of a text under `config`.
    pub fn of_class(class: &str, config: Option<Oid>) -> Option<Holds> {
        match (Metric::of_class(class), config) {
            (Some(m), None) => Some(Holds::Vector(m)),
            (None, config) => (class == LEXEMES).then_some(Holds::Lexemes(config)),
            _ => None,
        }
    }
}

/// `GetDefaultOpClass` finds none.
pub(crate) fn no_default_class(ty: Oid, method: &str) -> SqlError {
    undefined(format!(
        "data type {} has no default operator class for access method \"{method}\"",
        type_name(ty)
    ))
    .with_hint(
        "You must specify an operator class for the index or define a default operator class for \
         the data type.",
    )
}

/// What pgvector finds wrong once it begins to build an index on a column of type `ty`.
pub fn check_build(
    (method, holds): (Method, Holds),
    ty: SqlType,
    options: &Options,
) -> SqlResult<()> {
    let Holds::Vector(metric) = holds else {
        return Ok(());
    };
    if ty.typmod < 0 {
        return Err(invalid("column does not have dimensions".into()));
    }
    if ty.typmod > MAX_DIMENSIONS {
        let name = method.name();
        let e =
            format!("column cannot have more than {MAX_DIMENSIONS} dimensions for {name} index");
        return Err(SqlError::new(SqlState::PROGRAM_LIMIT_EXCEEDED, e));
    }
    // Its clusters are of directions there, and a line has two.
    if method == Method::Ivfflat && metric != Metric::L2 && ty.typmod == 1 {
        let e = "dimensions must be greater than one for this opclass";
        return Err(invalid(e.into()));
    }
    let given = |name, default| options.get(name).unwrap_or(default);
    if method == Method::Hnsw && given("ef_construction", EF_CONSTRUCTION) < 2 * given("m", M) {
        let e = "ef_construction must be greater than or equal to 2 * m";
        return Err(invalid(e.into()));
    }
    Ok(())
}
