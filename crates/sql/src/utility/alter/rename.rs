//! The `RENAME` of any relation, its columns and its constraints.

use pg_query::protobuf::{ObjectType, RenameStmt};

use crate::error::{SqlError, SqlResult};
use crate::utility::define::{TableName, table_name};

/// `ALTER ... RENAME`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rename {
    /// The relation.
    pub relation: TableName,
    /// What the command calls it.
    pub of: Kind,
    /// `IF EXISTS`.
    pub if_exists: bool,
    /// What gets another name.
    pub part: Part,
    /// The new name.
    pub to: String,
}

/// What a command calls a relation. `ALTER TABLE` and `ALTER INDEX` do not insist.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// `ALTER TABLE`.
    Table,
    /// `ALTER INDEX`.
    Index,
    /// `ALTER SEQUENCE`.
    Sequence,
    /// `ALTER VIEW`.
    View,
    /// `ALTER MATERIALIZED VIEW`.
    Materialized,
}

/// What is renamed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Part {
    /// The relation.
    Whole,
    /// A column of it.
    Column(String),
    /// A constraint of it.
    Constraint(String),
}

impl Kind {
    /// The tag of an `ALTER` of one.
    pub(crate) fn tag(self) -> &'static str {
        match self {
            Kind::Table => "ALTER TABLE",
            Kind::Index => "ALTER INDEX",
            Kind::Sequence => "ALTER SEQUENCE",
            Kind::View => "ALTER VIEW",
            Kind::Materialized => "ALTER MATERIALIZED VIEW",
        }
    }
}

pub(crate) fn kind(of: i32) -> SqlResult<Kind> {
    Ok(match ObjectType::try_from(of) {
        Ok(ObjectType::ObjectTable) => Kind::Table,
        Ok(ObjectType::ObjectIndex) => Kind::Index,
        Ok(ObjectType::ObjectSequence) => Kind::Sequence,
        Ok(ObjectType::ObjectView) => Kind::View,
        Ok(ObjectType::ObjectMatview) => Kind::Materialized,
        _ => return Err(SqlError::unsupported("this ALTER")),
    })
}

pub(crate) fn rename(r: &RenameStmt, sql: &str) -> SqlResult<Rename> {
    let part = r.subname.clone();
    let (of, part) = match ObjectType::try_from(r.rename_type) {
        Ok(ObjectType::ObjectColumn) => (kind(r.relation_type)?, Part::Column(part)),
        Ok(ObjectType::ObjectTabconstraint) => (Kind::Table, Part::Constraint(part)),
        _ => (kind(r.rename_type)?, Part::Whole),
    };
    Ok(Rename {
        relation: table_name(sql, r.relation.as_ref())?,
        of,
        if_exists: r.missing_ok,
        part,
        to: r.newname.clone(),
    })
}
