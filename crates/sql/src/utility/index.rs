//! `CREATE INDEX`, `DROP INDEX` and `DROP TABLE`.

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{
    DropBehavior, DropStmt, IndexStmt, Node, ObjectType, SortByDir, SortByNulls,
};

use super::Utility;
use super::define::{MAX_KEYS, TableName, table_name, too_many_keys};
use crate::bind::{inner, string};
use crate::error::{SqlError, SqlResult};
use crate::search::using::Written;
use crate::search::{KeyExpr, Using, no_default_class};
use crate::types::{Oid, TSQUERY, TSVECTOR, element_type, is_ordered, type_name};

/// `CREATE INDEX`.
#[derive(Clone, Debug, PartialEq)]
pub struct CreateIndex {
    /// The name given.
    pub name: Option<String>,
    /// The table.
    pub table: TableName,
    /// `UNIQUE`.
    pub unique: bool,
    /// `IF NOT EXISTS`.
    pub if_not_exists: bool,
    /// `CONCURRENTLY`.
    pub concurrently: bool,
    /// The columns by name, in key order; for an expression what Postgres calls it.
    pub columns: Vec<String>,
    /// The first of them, if that is an expression: only with `USING`.
    pub expr: Option<Box<KeyExpr>>,
    /// `USING` and what goes with it, for any method but `btree`.
    pub using: Option<Box<Using>>,
}

/// `DROP TABLE`, `DROP INDEX` or `DROP SEQUENCE`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Drop {
    /// The tables, indexes or sequences.
    pub names: Vec<TableName>,
    /// `IF EXISTS`.
    pub if_exists: bool,
    /// `CASCADE`.
    pub cascade: bool,
    /// `CONCURRENTLY`.
    pub concurrently: bool,
}

pub(super) fn create_index(sql: &str, i: &IndexStmt) -> SqlResult<CreateIndex> {
    let table = table_name(sql, i.relation.as_ref())?;
    let mut columns = Vec::with_capacity(i.index_params.len());
    let search = i.access_method != "btree";
    let mut expr = None;
    let mut using = Using {
        method: i.access_method.clone(),
        ..Using::default()
    };
    let mut refused = [
        (i.concurrent && !search, "CREATE INDEX CONCURRENTLY"),
        (i.where_clause.is_some(), "a partial index"),
        (!i.index_including_params.is_empty(), "INCLUDE"),
        (i.nulls_not_distinct, "NULLS NOT DISTINCT"),
        (!i.table_space.is_empty(), "TABLESPACE"),
        (!i.options.is_empty() && !search, "index storage parameters"),
    ]
    .into_iter()
    .find_map(|(given, feature)| given.then_some(feature));
    for p in &i.index_params {
        let Some(N::IndexElem(e)) = inner(p) else {
            continue;
        };
        let feature = if e.expr.is_some() && !search {
            Some("an index on an expression")
        } else if !e.collation.is_empty() || !e.opclassopts.is_empty() {
            Some("an index collation or class parameters")
        } else if search {
            // Only the first column's count: there may be one.
            if columns.is_empty() {
                using.class = e
                    .opclass
                    .iter()
                    .filter_map(string)
                    .map(Into::into)
                    .collect();
                using.order = if e.ordering != SortByDir::SortbyDefault as i32 {
                    Some("ASC/DESC")
                } else if e.nulls_ordering != SortByNulls::SortbyNullsDefault as i32 {
                    Some("NULLS FIRST/LAST")
                } else {
                    None
                };
            }
            None
        } else if !e.opclass.is_empty() {
            Some("an index operator class")
        } else if e.ordering > SortByDir::SortbyAsc as i32
            || e.nulls_ordering == SortByNulls::SortbyNullsFirst as i32
        {
            Some("DESC and NULLS in an index")
        } else {
            None
        };
        refused = refused.or(feature);
        let name = match e.expr.as_deref() {
            None => e.name.clone(),
            Some(node) => {
                let (sql, node) = (sql.to_string(), node.clone());
                let key = KeyExpr { sql, node };
                let name = key.name().to_string();
                if columns.is_empty() {
                    expr = Some(Box::new(key));
                }
                name
            }
        };
        columns.push(name);
    }
    if let Some(f) = refused {
        return Err(SqlError::unsupported(f));
    }
    if columns.len() > MAX_KEYS {
        return Err(too_many_keys());
    }
    if search {
        using.options = i.options.iter().map(option).collect::<SqlResult<_>>()?;
    }
    Ok(CreateIndex {
        name: (!i.idxname.is_empty()).then(|| i.idxname.clone()),
        table,
        unique: i.unique,
        if_not_exists: i.if_not_exists,
        concurrently: i.concurrent,
        columns,
        expr,
        using: search.then(|| Box::new(using)),
    })
}

/// A storage parameter, its value as `defGetString` gives it.
fn option(n: &Node) -> SqlResult<Written> {
    let refused = || SqlError::unsupported("this storage parameter");
    let Some(N::DefElem(d)) = inner(n) else {
        return Err(refused());
    };
    let value = match d.arg.as_deref().map(inner) {
        None => "true".to_string(),
        Some(Some(N::Integer(i))) => i.ival.to_string(),
        Some(Some(N::Float(f))) => f.fval.clone(),
        Some(Some(N::String(s))) => s.sval.clone(),
        Some(Some(N::TypeName(t))) => {
            let names: Vec<&str> = t.names.iter().filter_map(string).collect();
            names.join(".")
        }
        _ => return Err(refused()),
    };
    Ok((d.defnamespace.clone(), d.defname.clone(), value))
}

/// `GetDefaultOpClass`: refuses a type that a key cannot be of, as it has no order.
pub fn key_type(ty: Oid) -> SqlResult<()> {
    if matches!(element_type(ty).unwrap_or(ty), TSVECTOR | TSQUERY) {
        // Postgres takes one, though only its order comes of it and no search.
        return Err(SqlError::unsupported(&format!(
            "a key of type {}",
            type_name(ty)
        )));
    }
    if element_type(ty).is_some_and(|t| !is_ordered(t)) {
        // Postgres takes one, and refuses the second row.
        return Err(SqlError::unsupported(&format!(
            "a key of type {}",
            type_name(ty)
        )));
    }
    if is_ordered(ty) {
        return Ok(());
    }
    Err(no_default_class(ty, "btree"))
}

pub(super) fn drop(d: &DropStmt) -> SqlResult<Utility> {
    let command = match ObjectType::try_from(d.remove_type) {
        Ok(ObjectType::ObjectTable) => Utility::DropTable,
        Ok(ObjectType::ObjectSequence) => Utility::DropSequence,
        Ok(ObjectType::ObjectIndex) => Utility::DropIndex,
        Ok(ObjectType::ObjectView) => Utility::DropView,
        _ => return Err(SqlError::unsupported("this DROP")),
    };
    let names = d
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
                _ => return Err(SqlError::unsupported("a relation name with its database")),
            };
            Ok(TableName {
                schema,
                name: name.to_string(),
                position: None,
            })
        })
        .collect::<SqlResult<_>>()?;
    Ok(command(Drop {
        names,
        if_exists: d.missing_ok,
        cascade: d.behavior == DropBehavior::DropCascade as i32,
        concurrently: d.concurrent,
    }))
}
