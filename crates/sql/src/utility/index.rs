//! `CREATE INDEX` and `DROP TABLE`.

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{DropBehavior, DropStmt, IndexStmt, ObjectType, SortByDir, SortByNulls};

use super::define::{MAX_KEYS, TableName, table_name, too_many_keys};
use crate::bind::{inner, string};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::types::{Oid, element_type, is_comparable, type_name};

/// `CREATE INDEX`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreateIndex {
    /// The name given.
    pub name: Option<String>,
    /// The table.
    pub table: TableName,
    /// `UNIQUE`.
    pub unique: bool,
    /// `IF NOT EXISTS`.
    pub if_not_exists: bool,
    /// The columns by name, in key order.
    pub columns: Vec<String>,
}

/// `DROP TABLE`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DropTable {
    /// The tables.
    pub tables: Vec<TableName>,
    /// `IF EXISTS`.
    pub if_exists: bool,
    /// `CASCADE`.
    pub cascade: bool,
}

pub(super) fn create_index(sql: &str, i: &IndexStmt) -> SqlResult<CreateIndex> {
    let table = table_name(sql, i.relation.as_ref())?;
    let mut columns = Vec::with_capacity(i.index_params.len());
    let mut refused = [
        (i.concurrent, "CREATE INDEX CONCURRENTLY"),
        (i.where_clause.is_some(), "a partial index"),
        (!i.index_including_params.is_empty(), "INCLUDE"),
        (i.nulls_not_distinct, "NULLS NOT DISTINCT"),
        (!i.table_space.is_empty(), "TABLESPACE"),
        (!i.options.is_empty(), "index storage parameters"),
        (
            i.access_method != "btree",
            "an index access method but btree",
        ),
    ]
    .into_iter()
    .find_map(|(given, feature)| given.then_some(feature));
    for p in &i.index_params {
        let Some(N::IndexElem(e)) = inner(p) else {
            continue;
        };
        let feature = if e.expr.is_some() {
            Some("an index on an expression")
        } else if !e.collation.is_empty() || !e.opclass.is_empty() {
            Some("an index collation or operator class")
        } else if e.ordering > SortByDir::SortbyAsc as i32
            || e.nulls_ordering == SortByNulls::SortbyNullsFirst as i32
        {
            Some("DESC and NULLS in an index")
        } else {
            None
        };
        refused = refused.or(feature);
        columns.push(e.name.clone());
    }
    if let Some(f) = refused {
        return Err(SqlError::unsupported(f));
    }
    if columns.len() > MAX_KEYS {
        return Err(too_many_keys());
    }
    Ok(CreateIndex {
        name: (!i.idxname.is_empty()).then(|| i.idxname.clone()),
        table,
        unique: i.unique,
        if_not_exists: i.if_not_exists,
        columns,
    })
}

/// `GetDefaultOpClass`: refuses a type that a key cannot be of, as it has no order.
pub fn key_type(ty: Oid) -> SqlResult<()> {
    if element_type(ty).is_some_and(|t| !is_comparable(t)) {
        // Postgres takes one, and refuses the second row.
        return Err(SqlError::unsupported(&format!(
            "a key of type {}",
            type_name(ty)
        )));
    }
    if is_comparable(ty) {
        return Ok(());
    }
    let message = format!(
        "data type {} has no default operator class for access method \"btree\"",
        type_name(ty)
    );
    Err(SqlError::new(SqlState::UNDEFINED_OBJECT, message).with_hint(
        "You must specify an operator class for the index or define a default operator class for \
         the data type.",
    ))
}

pub(super) fn drop_table(d: &DropStmt) -> SqlResult<DropTable> {
    match ObjectType::try_from(d.remove_type) {
        Ok(ObjectType::ObjectTable) => {}
        Ok(ObjectType::ObjectIndex) => return Err(SqlError::unsupported("DROP INDEX")),
        _ => return Err(SqlError::unsupported("this DROP")),
    }
    let tables = d
        .objects
        .iter()
        .map(|o| {
            let names: Vec<&str> = match inner(o) {
                Some(N::List(l)) => l.items.iter().filter_map(string).collect(),
                _ => Vec::new(),
            };
            let (schema, name) = match names.as_slice() {
                [n] => (None, *n),
                [s, n] => (Some((*s).to_string()), *n),
                _ => return Err(SqlError::unsupported("a table name with its database")),
            };
            Ok(TableName {
                schema,
                name: name.to_string(),
                position: None,
            })
        })
        .collect::<SqlResult<_>>()?;
    Ok(DropTable {
        tables,
        if_exists: d.missing_ok,
        cascade: d.behavior == DropBehavior::DropCascade as i32,
    })
}
