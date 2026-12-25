//! `USING` a method: its class and its parameters, looked up as `DefineIndex` does.

use pscale_exec::scalar::search::config_oid;

use super::{
    Holds, Key, LEXEMES, Method, Metric, Options, RANKED, invalid, no_default_class, undefined,
};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::types::{JSONB, Oid, TEXT, TSVECTOR, VARCHAR, VECTOR, element_type, type_name};

/// A parameter as written: what stands before its name, the name and the value.
pub(crate) type Written = (String, String, String);

/// `USING method` and what goes with it, as written.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Using {
    pub(crate) method: String,
    /// The operator class of the first column, in parts.
    pub(crate) class: Vec<String>,
    /// `ASC/DESC` or `NULLS FIRST/LAST`, if the first column has one.
    pub(crate) order: Option<&'static str>,
    pub(crate) options: Vec<Written>,
}

/// pgvector's other classes and the methods that have them.
const MISSING: [(&str, &str); 11] = [
    ("vector_l1_ops", "hnsw"),
    ("halfvec_l2_ops", "hnsw ivfflat"),
    ("halfvec_ip_ops", "hnsw ivfflat"),
    ("halfvec_cosine_ops", "hnsw ivfflat"),
    ("halfvec_l1_ops", "hnsw"),
    ("sparsevec_l2_ops", "hnsw"),
    ("sparsevec_ip_ops", "hnsw"),
    ("sparsevec_cosine_ops", "hnsw"),
    ("sparsevec_l1_ops", "hnsw"),
    ("bit_hamming_ops", "hnsw ivfflat"),
    ("bit_jaccard_ops", "hnsw"),
];

const ANYARRAY: Oid = 2277;
pub(super) const TEXT_ARRAY: Oid = 1009;

/// The classes of the methods here with the types they take; those of `hnsw` are `ivfflat`'s too.
const CLASSES: [(&str, Method, Oid); 9] = [
    (Metric::L2.class(), Method::Hnsw, VECTOR),
    (Metric::InnerProduct.class(), Method::Hnsw, VECTOR),
    (Metric::Cosine.class(), Method::Hnsw, VECTOR),
    (LEXEMES, Method::Gin, TSVECTOR),
    ("jsonb_ops", Method::Gin, JSONB),
    ("jsonb_path_ops", Method::Gin, JSONB),
    ("array_ops", Method::Gin, ANYARRAY),
    (RANKED, Method::Bm25, TEXT),
    ("text_array_bm25_ops", Method::Bm25, TEXT_ARRAY),
];

impl Using {
    /// The method and the parameters, which `DefineIndex` checks before it looks for the `keys`
    /// columns.
    pub fn read(&self, unique: bool, keys: usize) -> SqlResult<(Method, Options)> {
        let name = &self.method;
        let method = match (Method::named(name), &**name) {
            (Some(m), _) => m,
            (_, "hash" | "gist" | "spgist" | "brin") => {
                return Err(SqlError::unsupported(&format!("the access method {name}")));
            }
            _ => {
                return Err(undefined(format!(
                    "access method \"{name}\" does not exist"
                )));
            }
        };
        if unique {
            return Err(self.lacks("unique indexes"));
        }
        if keys > 1 && method == Method::Gin {
            return Err(SqlError::unsupported("a gin index over several columns"));
        }
        if keys > 1 && method == Method::Bm25 {
            return Err(SqlError::unsupported("a bm25 index over several columns"));
        }
        if keys > 1 {
            return Err(self.lacks("multicolumn indexes"));
        }
        Ok((method, Options::read(method, &self.options)?))
    }

    fn lacks(&self, what: &str) -> SqlError {
        let e = format!("access method \"{}\" does not support {what}", self.method);
        SqlError::new(SqlState::FEATURE_NOT_SUPPORTED, e)
    }

    /// What an index over `key` has of a row (`ComputeIndexAttrs`), its class looked up on `path`.
    pub fn holds(
        &self,
        (method, options): (Method, &Options),
        key: &Key,
        path: &[String],
    ) -> SqlResult<Holds> {
        if key.mutable {
            let e = "functions in index expression must be marked IMMUTABLE";
            return Err(SqlError::new(SqlState::INVALID_OBJECT_DEFINITION, e));
        }
        let (name, ty) = (method.name(), key.ty.oid);
        let class = match self.class.as_slice() {
            [] => match (method, ty) {
                (Method::Ivfflat, VECTOR) => Metric::L2.class(),
                (Method::Gin, TSVECTOR) => LEXEMES,
                (Method::Bm25, TEXT | VARCHAR) => RANKED,
                (Method::Bm25, TEXT_ARRAY) => return Err(over(method, ty)),
                (Method::Gin, _) if ty == JSONB || element_type(ty).is_some() => {
                    return Err(over(method, ty));
                }
                _ => return Err(no_default_class(ty, name)),
            },
            [.., class] => self.class(method, class, ty, path)?,
        };
        if let Some(order) = self.order {
            return Err(self.lacks(&format!("{order} options")));
        }
        let config = match method {
            // An index over `to_tsvector(..)` has no column of its own type.
            Method::Bm25 if key.config.is_some() => None,
            Method::Bm25 => Some(options.configuration().ok_or_else(|| {
                let hint = "Specify text_config when creating the index: CREATE INDEX ... USING \
                            bm25(column) WITH (text_config='english')";
                invalid("text_config parameter is required for bm25 indexes".into()).with_hint(hint)
            })?),
            _ => None,
        };
        let config = match config {
            Some(config) => Some(config_oid(config)),
            None => key.config,
        };
        let holds = Holds::of_class(class, config);
        let holds = holds.filter(|_| key.column.is_some());
        holds.ok_or_else(|| SqlError::unsupported("an index on this expression"))
    }

    /// The class that the definition names, if it takes values of type `ty`.
    fn class(
        &self,
        method: Method,
        class: &str,
        ty: Oid,
        path: &[String],
    ) -> SqlResult<&'static str> {
        let schema = match self.class.as_slice() {
            [schema, _] => Some(&**schema),
            [_] => None,
            _ => return Err(SqlError::unsupported("a class name with its database")),
        };
        if let Some(s) = schema
            && !matches!(s, "public" | "pg_catalog" | "information_schema")
        {
            let e = format!("schema \"{s}\" does not exist");
            return Err(SqlError::new(SqlState::INVALID_SCHEMA_NAME, e));
        }
        // Of `hnsw` and `ivfflat` each has the other's too.
        let kin = |m| match m {
            Method::Ivfflat => Method::Hnsw,
            m => m,
        };
        // An extension's are in `public`; `pg_catalog` is always looked in.
        let here = match (schema, method) {
            (Some(s), Method::Gin) => s == "pg_catalog",
            (None, Method::Gin) => true,
            (Some(s), _) => s == "public",
            (None, _) => path.iter().any(|s| s == "public"),
        };
        let is_named = |(n, methods): &(&str, &str)| *n == class && methods.contains(method.name());
        if here && MISSING.iter().any(is_named) {
            return Err(SqlError::unsupported(&format!(
                "the operator class {class}"
            )));
        }
        let mut classes = CLASSES.iter().filter(|c| c.0 == class);
        let known = classes.find(|c| here && c.1 == kin(method));
        let Some(&(known, _, takes)) = known else {
            let (class, name) = (self.class.join("."), method.name());
            let e = format!("operator class \"{class}\" does not exist for access method");
            return Err(undefined(format!("{e} \"{name}\"")));
        };
        let fits = match takes {
            ANYARRAY => element_type(ty).is_some(),
            TEXT => matches!(ty, TEXT | VARCHAR),
            of => of == ty,
        };
        if !fits {
            let e = format!(
                "operator class \"{}\" does not accept data type {}",
                self.class.join("."),
                type_name(ty)
            );
            return Err(SqlError::new(SqlState::DATATYPE_MISMATCH, e));
        }
        match takes {
            VECTOR | TSVECTOR | TEXT => Ok(known),
            _ => Err(over(method, ty)),
        }
    }
}

pub(super) fn over(method: Method, ty: Oid) -> SqlError {
    let (method, ty) = (method.name(), type_name(ty));
    SqlError::unsupported(&format!("a {method} index over the type {ty}"))
}
