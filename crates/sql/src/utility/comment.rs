//! `COMMENT ON`.

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{CommentStmt, ObjectType};

use super::define::TableName;
use crate::bind::{inner, string};
use crate::error::{SqlError, SqlResult, SqlState};

/// `COMMENT ON`.
#[derive(Clone, Debug, PartialEq)]
pub struct Comment {
    /// What it is on.
    pub on: CommentOn,
    /// The comment. `NULL` and an empty one take away what there is.
    pub to: Option<String>,
}

/// What a comment is on.
#[derive(Clone, Debug, PartialEq)]
pub enum CommentOn {
    /// A relation of this kind.
    Relation(Commented, TableName),
    /// A column of a relation.
    Column(TableName, String),
    /// A constraint of a table.
    Constraint(TableName, String),
    /// Something with a name alone.
    Fixed(Fixed, String),
}

/// A kind of relation that `COMMENT ON` names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Commented {
    /// `TABLE`.
    Table,
    /// `VIEW`.
    View,
    /// `MATERIALIZED VIEW`.
    Materialized,
    /// `INDEX`.
    Index,
    /// `SEQUENCE`.
    Sequence,
}

/// A kind of object that every database has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fixed {
    /// `SCHEMA`.
    Schema,
    /// `DATABASE`.
    Database,
    /// `EXTENSION`.
    Extension,
}

pub(super) fn comment(c: &CommentStmt) -> SqlResult<Comment> {
    let object = c.object.as_deref().and_then(inner);
    let mut names: Vec<String> = match object {
        Some(N::List(l)) => { l.items.iter() }
            .filter_map(string)
            .map(str::to_string)
            .collect(),
        Some(N::String(s)) => vec![s.sval.clone()],
        _ => Vec::new(),
    };
    let relation = |kind, names| Ok(CommentOn::Relation(kind, relation(names)?));
    let on = match ObjectType::try_from(c.objtype) {
        Ok(ObjectType::ObjectTable) => relation(Commented::Table, names)?,
        Ok(ObjectType::ObjectView) => relation(Commented::View, names)?,
        Ok(ObjectType::ObjectMatview) => relation(Commented::Materialized, names)?,
        Ok(ObjectType::ObjectIndex) => relation(Commented::Index, names)?,
        Ok(ObjectType::ObjectSequence) => relation(Commented::Sequence, names)?,
        Ok(kind @ (ObjectType::ObjectColumn | ObjectType::ObjectTabconstraint)) => {
            let part = names.pop().unwrap_or_default();
            if names.is_empty() {
                let e = "column name must be qualified";
                return Err(SqlError::new(SqlState::SYNTAX_ERROR, e));
            }
            let of = self::relation(names)?;
            match kind {
                ObjectType::ObjectColumn => CommentOn::Column(of, part),
                _ => CommentOn::Constraint(of, part),
            }
        }
        Ok(kind) => {
            let kind = match kind {
                ObjectType::ObjectSchema => Fixed::Schema,
                ObjectType::ObjectDatabase => Fixed::Database,
                ObjectType::ObjectExtension => Fixed::Extension,
                _ => return Err(SqlError::unsupported("COMMENT ON this kind of object")),
            };
            CommentOn::Fixed(kind, names.pop().unwrap_or_default())
        }
        Err(_) => return Err(SqlError::unsupported("COMMENT ON this kind of object")),
    };
    Ok(Comment {
        on,
        to: (!c.comment.is_empty()).then(|| c.comment.clone()),
    })
}

fn relation(names: Vec<String>) -> SqlResult<TableName> {
    let (schema, name) = match <[String; 2]>::try_from(names) {
        Ok([schema, name]) => (Some(schema), name),
        Err(mut names) => match (names.len(), names.pop()) {
            (1, Some(name)) => (None, name),
            _ => return Err(SqlError::unsupported("a relation name with its database")),
        },
    };
    Ok(TableName {
        schema,
        name,
        only: false,
        position: None,
    })
}
