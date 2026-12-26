//! The columns of a new table (`transformColumnDefinition`).

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{ColumnDef as PgColumn, ConstrType, TypeName, a_const};
use pscale_exec::types::TypeKind;

use super::super::sequence::SequenceOptions;
use super::super::syntax;
use super::{Reader, TableName, attrs, constraint};
use crate::bind::{inner, string};
use crate::catalog::ColumnDef;
use crate::error::{SqlError, SqlResult, SqlState};
use crate::types::{self, INT2, INT4, INT8, Oid, SqlType};

/// The sequence that comes with a `serial` or an identity column.
#[derive(Clone, Debug, PartialEq)]
pub struct NewSequence {
    /// The column's ordinal.
    pub column: usize,
    /// The name given.
    pub name: Option<TableName>,
    /// What is said of it.
    pub options: SequenceOptions,
    /// Whether it is an identity column, and if its numbers are always generated.
    pub always: Option<bool>,
}

/// The type of a `serial` column's numbers, if it is one.
pub(in crate::utility) fn serial(t: Option<&TypeName>) -> Option<Oid> {
    let [name] = &t?.names[..] else {
        return None;
    };
    match string(name)? {
        "smallserial" | "serial2" => Some(INT2),
        "serial" | "serial4" => Some(INT4),
        "bigserial" | "serial8" => Some(INT8),
        _ => None,
    }
}

impl<'a> Reader<'a> {
    pub(in crate::utility) fn column(&mut self, d: &'a PgColumn) -> SqlResult<()> {
        if d.coll_clause.is_some() {
            self.refuse("COLLATE");
        }
        if !d.storage_name.is_empty() || !d.compression.is_empty() {
            self.refuse("column STORAGE and COMPRESSION");
        }
        let (table, name) = (self.table, &d.colname);
        let type_name = d.type_name.as_ref();
        let ty = column_type(type_name, self.sql)?;
        if let Some(ty) =
            ty.filter(|t| matches!(t.oid, types::VOID | types::RECORD | types::RECORDARRAY))
        {
            let of = types::type_name(ty.oid);
            let e = format!("column \"{name}\" has pseudo-type {of}");
            return Err(SqlError::new(SqlState::INVALID_TABLE_DEFINITION, e));
        }
        if ty.is_none() {
            self.refuse("this column type");
        }
        // A refused type still lets the rest be checked.
        let ty = ty.unwrap_or(SqlType::new(types::TEXT));
        let mut col = ColumnDef {
            name: name.as_str().into(),
            ty,
            not_null: false,
            old_nulls: false,
            default: None,
            identity: None,
            stats: None,
        };
        let serial = serial(type_name);
        if serial.is_some() {
            self.sequences.push(NewSequence {
                column: self.before + self.columns.len(),
                name: None,
                options: SequenceOptions::new(&[], self.sql, serial, false),
                always: None,
            });
        }
        let deferrals = attrs::deferrals(self.sql, d.constraints.iter().filter_map(constraint))?;
        let (here, sql) = (self.before + self.columns.len(), self.sql);
        let said = |what: &str, at| {
            let e = format!("{what} for column \"{name}\" of table \"{table}\"");
            syntax(e, sql, at)
        };
        let conflict = |at| said("conflicting NULL/NOT NULL declarations", at);
        let twice_default = |at| said("multiple default values specified", at);
        let both = |at| said("both default and identity specified", at);
        let (mut nullable, mut identity) = (false, false);
        for (k, deferral) in { d.constraints.iter() }
            .filter_map(constraint)
            .zip(deferrals)
        {
            let at = k.location;
            match ConstrType::try_from(k.contype) {
                Ok(t @ (ConstrType::ConstrNull | ConstrType::ConstrNotnull)) => {
                    let is_null = t == ConstrType::ConstrNull;
                    if (is_null && col.not_null) || (!is_null && nullable) {
                        return Err(conflict(at));
                    }
                    nullable |= is_null;
                    col.not_null |= !is_null;
                }
                Ok(ConstrType::ConstrDefault) if col.default.is_some() => {
                    return Err(twice_default(at));
                }
                Ok(ConstrType::ConstrDefault) => col.default = Some(String::new()),
                Ok(ConstrType::ConstrIdentity) => {
                    if identity {
                        return Err(said("multiple identity specifications", at));
                    }
                    let mut options =
                        SequenceOptions::new(&k.options, self.sql, Some(ty.oid), true);
                    self.sequences.push(NewSequence {
                        column: here,
                        name: options.take_name()?,
                        options,
                        always: Some(k.generated_when == "a"),
                    });
                    if nullable {
                        return Err(conflict(at));
                    }
                    (col.not_null, identity) = (true, true);
                }
                _ => self.constraint(k, Some(name), deferral)?,
            }
            if identity && col.default.is_some() {
                return Err(both(at));
            }
        }
        // As if `DEFAULT nextval(...) NOT NULL` were written last.
        if serial.is_some() {
            if col.default.is_some() {
                return Err(twice_default(-1));
            }
            if nullable {
                return Err(conflict(-1));
            }
            (col.default, col.not_null) = (Some(String::new()), true);
        }
        if identity && serial.is_some() {
            return Err(both(-1));
        }
        self.columns.push(col);
        Ok(())
    }
}

/// The schema that type `t` is said to be in, and the error if there is none.
pub(in crate::utility) fn type_schema<'a>(
    t: Option<&'a TypeName>,
    sql: &str,
) -> Option<(&'a str, SqlError)> {
    let t = t?;
    let [schema, _] = &t.names[..] else {
        return None;
    };
    let schema = string(schema)?;
    let e = format!("schema \"{schema}\" does not exist");
    let e = SqlError::at(SqlState::INVALID_SCHEMA_NAME, e, sql, t.location);
    Some((schema, e))
}

/// `typenameType`: the type a column names, `None` for one Postgres knows and pscale does not
/// store.
pub(in crate::utility) fn column_type(
    t: Option<&TypeName>,
    sql: &str,
) -> SqlResult<Option<SqlType>> {
    let t = t.ok_or_else(|| SqlError::unsupported("a column without a type"))?;
    let names: Vec<&str> = t.names.iter().filter_map(string).collect();
    let (name, schema) = match names.as_slice() {
        [n] => (*n, None),
        [s, n] => (*n, Some(*s)),
        _ => return Err(SqlError::unsupported("this type name")),
    };
    if let Some(oid) = serial(Some(t)) {
        if !t.array_bounds.is_empty() {
            let message = "array of serial is not implemented";
            return Err(SqlError::at(
                SqlState::FEATURE_NOT_SUPPORTED,
                message,
                sql,
                t.location,
            ));
        }
        return Ok(Some(SqlType::new(oid)));
    }
    let mut mods = Vec::with_capacity(t.typmods.len());
    for m in &t.typmods {
        match inner(m) {
            Some(N::AConst(c)) => match &c.val {
                Some(a_const::Val::Ival(i)) => mods.push(i.ival),
                _ => return Err(SqlError::unsupported("this type modifier")),
            },
            _ => return Err(SqlError::unsupported("this type modifier")),
        }
    }
    let named = types::resolve_type_name(schema, name, &mods, false);
    let ty = match types::bounded(named, !t.array_bounds.is_empty()) {
        Ok(ty) => ty,
        Err(e) if e.code == SqlState::FEATURE_NOT_SUPPORTED => return Ok(None),
        Err(e) if e.position.is_none() => {
            return Err(SqlError::at(e.code, e.message, sql, t.location));
        }
        Err(e) => return Err(e),
    };
    let stored = TypeKind::of_oid(ty.oid).is_some();
    Ok((stored && !t.setof && !t.pct_type).then_some(ty))
}
