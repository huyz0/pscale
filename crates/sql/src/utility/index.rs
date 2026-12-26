//! `CREATE INDEX`, `DROP INDEX` and `DROP TABLE`.

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{
    DropBehavior, DropStmt, IndexStmt, Node, ObjectType, SortByDir, SortByNulls, TruncateStmt,
};

use super::Utility;
use super::define::{MAX_KEYS, TableName, table_name, too_many_keys};
use crate::bind::{inner, string};
use crate::error::{SqlError, SqlResult, SqlState};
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
    /// Their operator classes in parts, one for each, empty where none is given. Of `btree` only.
    pub classes: Vec<Vec<String>>,
    /// The first of them, if that is an expression: only with `USING`.
    pub expr: Option<Box<KeyExpr>>,
    /// Those of `INCLUDE`: only with `USING`.
    pub included: Vec<Included>,
    /// `USING` and what goes with it, for any method but `btree`.
    pub using: Option<Box<Using>>,
}

/// A column of `INCLUDE`.
#[derive(Clone, Debug, PartialEq)]
pub struct Included {
    /// Its name; empty for an expression.
    pub name: String,
    /// What is wrong with it, to be said once those before it are found to be there and in order.
    pub refused: Option<SqlError>,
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

/// `TRUNCATE`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Truncate {
    /// The tables.
    pub names: Vec<TableName>,
    /// `RESTART IDENTITY`.
    pub restart: bool,
    /// `CASCADE`.
    pub cascade: bool,
}

pub(super) fn create_index(sql: &str, i: &IndexStmt) -> SqlResult<CreateIndex> {
    let table = table_name(sql, i.relation.as_ref())?;
    let mut columns = Vec::with_capacity(i.index_params.len());
    let mut classes = Vec::with_capacity(i.index_params.len());
    let search = i.access_method != "btree";
    let mut expr = None;
    let mut using = Using {
        method: i.access_method.clone(),
        ..Using::default()
    };
    let mut refused = [
        (i.concurrent && !search, "CREATE INDEX CONCURRENTLY"),
        (i.where_clause.is_some(), "a partial index"),
        (!i.index_including_params.is_empty() && !search, "INCLUDE"),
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
        let class = || {
            { e.opclass.iter().filter_map(string) }
                .map(Into::into)
                .collect()
        };
        let feature = if e.expr.is_some() && !search {
            Some("an index on an expression")
        } else if !e.collation.is_empty() || !e.opclassopts.is_empty() {
            Some("an index collation or class parameters")
        } else if search {
            // Only the first column's count: there may be one.
            if columns.is_empty() {
                using.class = class();
                using.order = if e.ordering != SortByDir::SortbyDefault as i32 {
                    Some("ASC/DESC")
                } else if e.nulls_ordering != SortByNulls::SortbyNullsDefault as i32 {
                    Some("NULLS FIRST/LAST")
                } else {
                    None
                };
            }
            None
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
        if !search {
            classes.push(class());
        }
    }
    if let Some(f) = refused {
        return Err(SqlError::unsupported(f));
    }
    if columns.len() + i.index_including_params.len() > MAX_KEYS {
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
        classes,
        expr,
        included: i
            .index_including_params
            .iter()
            .filter_map(included)
            .collect(),
        using: search.then(|| Box::new(using)),
    })
}

/// A column of `INCLUDE` and what is wrong with it, in `ComputeIndexAttrs`'s order.
fn included(p: &Node) -> Option<Included> {
    let Some(N::IndexElem(e)) = inner(p) else {
        return None;
    };
    let lacks = [
        (!e.collation.is_empty(), "a collation"),
        (!e.opclass.is_empty(), "an operator class"),
        (
            e.ordering != SortByDir::SortbyDefault as i32,
            "ASC/DESC options",
        ),
        (
            e.nulls_ordering != SortByNulls::SortbyNullsDefault as i32,
            "NULLS FIRST/LAST options",
        ),
    ];
    let lacks = lacks
        .into_iter()
        .find_map(|(has, what)| has.then_some(what));
    let refused = match lacks {
        _ if e.expr.is_some() => Some(SqlError::new(
            SqlState::FEATURE_NOT_SUPPORTED,
            "expressions are not supported in included columns",
        )),
        what => what.map(|what| {
            let e = format!("including column does not support {what}");
            SqlError::new(SqlState::INVALID_OBJECT_DEFINITION, e)
        }),
    };
    let name = e.name.clone();
    Some(Included { name, refused })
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

pub(super) fn truncate(t: &TruncateStmt, sql: &str) -> SqlResult<Truncate> {
    let mut names = Vec::with_capacity(t.relations.len());
    for r in &t.relations {
        let r = match inner(r) {
            Some(N::RangeVar(r)) => Some(r),
            _ => None,
        };
        // Its errors do not say where it stands.
        names.push(TableName {
            position: None,
            ..table_name(sql, r)?
        });
    }
    Ok(Truncate {
        names,
        restart: t.restart_seqs,
        cascade: t.behavior == DropBehavior::DropCascade as i32,
    })
}

pub(super) fn drop(d: &DropStmt) -> SqlResult<Utility> {
    let command = match ObjectType::try_from(d.remove_type) {
        Ok(ObjectType::ObjectTable) => Utility::DropTable,
        Ok(ObjectType::ObjectSequence) => Utility::DropSequence,
        Ok(ObjectType::ObjectIndex) => Utility::DropIndex,
        Ok(ObjectType::ObjectView) => Utility::DropView,
        Ok(ObjectType::ObjectMatview) => Utility::DropMaterialized,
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
                only: false,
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
