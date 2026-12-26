//! The options of `CREATE SEQUENCE`, `ALTER SEQUENCE` and identity columns (`init_params`).

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{AlterSeqStmt, CreateSeqStmt, DefElem, Node};

use super::define::{TableName, column_type, table_name, type_schema};
use crate::bind::{inner, string};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::sequence::{SequenceParams, SequenceState, bounds};
use crate::types::{INT2, INT4, INT8, Oid, type_name};

/// `CREATE SEQUENCE`.
#[derive(Clone, Debug, PartialEq)]
pub struct CreateSequence {
    /// Its name.
    pub name: TableName,
    /// `IF NOT EXISTS`.
    pub if_not_exists: bool,
    /// What is said of it.
    pub options: SequenceOptions,
}

/// `ALTER SEQUENCE` with options.
#[derive(Clone, Debug, PartialEq)]
pub struct AlterSequence {
    /// Its name.
    pub name: TableName,
    /// `IF EXISTS`.
    pub if_exists: bool,
    /// What is said of it.
    pub options: SequenceOptions,
}

/// `OWNED BY`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OwnedBy {
    /// `NONE`.
    None,
    /// A column of a table.
    Column(TableName, String),
}

/// The options as written, read once the sequence is known.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SequenceOptions {
    options: Vec<DefElem>,
    sql: String,
    /// The type of an identity or a `serial` column.
    column: Option<Oid>,
    identity: bool,
}

/// What options make of a sequence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SequenceChange {
    /// What it counts by from now on.
    pub params: SequenceParams,
    /// How far it is, if they changed anything that numbers depend on.
    pub state: Option<SequenceState>,
    /// `OWNED BY`.
    pub owner: Option<OwnedBy>,
}

pub(super) fn create(c: &CreateSeqStmt, sql: &str) -> SqlResult<CreateSequence> {
    Ok(CreateSequence {
        // Its errors do not say where it stands.
        name: TableName {
            position: None,
            ..named(sql, c.sequence.as_ref())?
        },
        if_not_exists: c.if_not_exists,
        options: SequenceOptions::new(&c.options, sql, None, c.for_identity),
    })
}

pub(super) fn alter(a: &AlterSeqStmt, sql: &str) -> SqlResult<AlterSequence> {
    Ok(AlterSequence {
        name: named(sql, a.sequence.as_ref())?,
        if_exists: a.missing_ok,
        options: SequenceOptions::new(&a.options, sql, None, a.for_identity),
    })
}

fn named(sql: &str, r: Option<&pg_query::protobuf::RangeVar>) -> SqlResult<TableName> {
    match r.map(|r| &*r.relpersistence) {
        Some("t") => Err(SqlError::unsupported("a temporary sequence")),
        Some("u") => Err(SqlError::unsupported("an unlogged sequence")),
        _ => table_name(sql, r),
    }
}

impl SequenceOptions {
    /// `options` in `sql`; `column` is the type of the column that the sequence is made for.
    pub(super) fn new(options: &[Node], sql: &str, column: Option<Oid>, identity: bool) -> Self {
        let defs = options.iter().filter_map(|n| match inner(n) {
            Some(N::DefElem(d)) => Some((**d).clone()),
            _ => None,
        });
        SequenceOptions {
            options: defs.collect(),
            sql: sql.into(),
            column,
            identity,
        }
    }

    /// Takes `SEQUENCE NAME` out, which only an identity column may have.
    pub(super) fn take_name(&mut self) -> SqlResult<Option<TableName>> {
        let mut found = None;
        let mut i = 0;
        while let Some(d) = self.options.get(i) {
            match &*d.defname {
                "sequence_name" if found.is_some() => return Err(self.twice(d)),
                "sequence_name" => found = Some(relation(&names(d))?),
                "logged" => {}
                "unlogged" => return Err(SqlError::unsupported("an unlogged sequence")),
                _ => {
                    i += 1;
                    continue;
                }
            }
            self.options.remove(i);
        }
        Ok(found)
    }

    fn twice(&self, d: &DefElem) -> SqlError {
        let e = "conflicting or redundant options";
        SqlError::at(SqlState::SYNTAX_ERROR, e, &self.sql, d.location)
    }

    /// Whether they say more than whose the sequence is.
    pub fn count(&self) -> bool {
        self.options.iter().any(|d| d.defname != "owned_by")
    }

    /// The schema in which its type is looked for, if that is written, and the error if there is none.
    pub fn type_schema(&self) -> Option<(&str, SqlError)> {
        let given = self.options.iter().find(|d| d.defname == "as")?;
        match given.arg.as_deref().and_then(inner) {
            Some(N::TypeName(t)) => type_schema(Some(t), &self.sql),
            _ => None,
        }
    }

    /// The sequence that the options make, of what it `was`, or of nothing.
    pub fn read(&self, was: Option<(SequenceParams, SequenceState)>) -> SqlResult<SequenceChange> {
        const KNOWN: [&str; 9] = [
            "as",
            "increment",
            "start",
            "restart",
            "maxvalue",
            "minvalue",
            "cache",
            "cycle",
            "owned_by",
        ];
        let mut given: [Option<&DefElem>; 9] = [None; 9];
        for d in &self.options {
            let Some(i) = KNOWN.iter().position(|n| *n == d.defname) else {
                return Err(match &*d.defname {
                    "sequence_name" => {
                        let e = "invalid sequence option SEQUENCE NAME";
                        SqlError::at(SqlState::SYNTAX_ERROR, e, &self.sql, d.location)
                    }
                    _ => SqlError::unsupported("this sequence option"),
                });
            };
            if given[i].is_some() || (i == 0 && self.column.is_some()) {
                return Err(self.twice(d));
            }
            given[i] = Some(d);
        }
        let [ty, increment, start, restart, max, min, cache, cycle, owner] = given;
        let mut owned_by = None;
        if let Some(d) = owner {
            owned_by = Some(owned(&names(d))?);
        }
        let new_type = match ty {
            Some(d) => Some(self.sequence_type(d)?),
            None => self.column.or(was.is_none().then_some(INT8)),
        };
        if let Some(ty) = new_type
            && !matches!(ty, INT2 | INT4 | INT8)
        {
            return Err(invalid(format!(
                "{} must be smallint, integer, or bigint",
                if self.identity {
                    "identity column type"
                } else {
                    "sequence type"
                }
            )));
        }
        let old = was.map(|w| w.0);
        let ty = new_type.or(old.map(|o| o.ty)).unwrap_or(INT8);
        // Bounds that were the old type's become the new one's.
        let follows = |of: fn((i64, i64)) -> i64, was: fn(SequenceParams) -> i64| {
            new_type.is_some() && old.is_some_and(|o| of(bounds(o.ty)) == was(o))
        };
        let (reset_max, reset_min) = (follows(|b| b.1, |o| o.max), follows(|b| b.0, |o| o.min));
        let step = match increment.map(number).transpose()? {
            Some(0) => return Err(invalid("INCREMENT must not be zero".into())),
            Some(n) => n,
            None => old.map_or(1, |o| o.increment),
        };
        let (least, most) = bounds(ty);
        // `NO MAXVALUE` has no argument.
        let bound = |d: Option<&DefElem>, reset: bool, keep: Option<i64>, default: i64| match d {
            Some(d) if d.arg.is_some() => number(d),
            None if !reset && let Some(keep) = keep => Ok(keep),
            _ => Ok(default),
        };
        let top = if step > 0 || reset_max { most } else { -1 };
        let max = bound(max, reset_max, old.map(|o| o.max), top)?;
        let outside = |what: &str, n: i64| {
            let ty = type_name(ty);
            Err(invalid(format!(
                "{what} ({n}) is out of range for sequence data type {ty}"
            )))
        };
        if !(least..=most).contains(&max) {
            return outside("MAXVALUE", max);
        }
        let bottom = if step < 0 || reset_min { least } else { 1 };
        let min = bound(min, reset_min, old.map(|o| o.min), bottom)?;
        if !(least..=most).contains(&min) {
            return outside("MINVALUE", min);
        }
        if min >= max {
            return Err(invalid(format!(
                "MINVALUE ({min}) must be less than MAXVALUE ({max})"
            )));
        }
        let begin = match (start.map(number).transpose()?, old) {
            (Some(n), _) => n,
            (None, Some(o)) => o.start,
            (None, None) if step > 0 => min,
            (None, None) => max,
        };
        within("START", begin, (min, max))?;
        let mut state = was.map(|w| w.1);
        if let Some(d) = restart {
            let last = if d.arg.is_some() { number(d)? } else { begin };
            state = Some(SequenceState {
                last,
                called: false,
            });
        }
        let state = state.unwrap_or(SequenceState {
            last: begin,
            called: false,
        });
        within("RESTART", state.last, (min, max))?;
        let cache = match cache.map(number).transpose()? {
            Some(n) if n <= 0 => {
                return Err(invalid(format!("CACHE ({n}) must be greater than zero")));
            }
            Some(n) => n,
            None => old.map_or(1, |o| o.cache),
        };
        let cycle = match cycle.and_then(|d| d.arg.as_deref()).and_then(inner) {
            Some(N::Boolean(b)) => b.boolval,
            Some(_) => return Err(SqlError::unsupported("this CYCLE")),
            None => old.is_some_and(|o| o.cycle),
        };
        Ok(SequenceChange {
            params: SequenceParams {
                ty,
                start: begin,
                increment: step,
                min,
                max,
                cache,
                cycle,
            },
            state: (self.count() || was.is_none()).then_some(state),
            owner: owned_by,
        })
    }

    fn sequence_type(&self, d: &DefElem) -> SqlResult<Oid> {
        let Some(N::TypeName(t)) = d.arg.as_deref().and_then(inner) else {
            return Err(SqlError::unsupported("this sequence type"));
        };
        // Any other type that there is has the same answer as `text`.
        Ok(column_type(Some(t), &self.sql)?.map_or(crate::types::TEXT, |t| t.oid))
    }
}

fn invalid(message: String) -> SqlError {
    SqlError::new(SqlState::INVALID_PARAMETER_VALUE, message)
}

fn within(what: &str, n: i64, (min, max): (i64, i64)) -> SqlResult<()> {
    if n < min {
        return Err(invalid(format!(
            "{what} value ({n}) cannot be less than MINVALUE ({min})"
        )));
    } else if n > max {
        return Err(invalid(format!(
            "{what} value ({n}) cannot be greater than MAXVALUE ({max})"
        )));
    }
    Ok(())
}

/// `defGetInt64`: numbers past an `int4` come as text.
fn number(d: &DefElem) -> SqlResult<i64> {
    match d.arg.as_deref().and_then(inner) {
        Some(N::Integer(i)) => Ok(i.ival.into()),
        Some(N::Float(f)) => match f.fval.parse() {
            Ok(n) => Ok(n),
            Err(_) if f.fval.bytes().all(|b| b.is_ascii_digit() || b == b'-') => {
                Err(SqlError::new(
                    SqlState::NUMERIC_VALUE_OUT_OF_RANGE,
                    format!("value \"{}\" is out of range for type bigint", f.fval),
                ))
            }
            Err(_) => Err(SqlError::new(
                SqlState::INVALID_TEXT_REPRESENTATION,
                format!("invalid input syntax for type bigint: \"{}\"", f.fval),
            )),
        },
        _ => {
            let e = format!("{} requires a numeric value", d.defname);
            Err(SqlError::new(SqlState::SYNTAX_ERROR, e))
        }
    }
}

/// The parts of a name that an option holds.
fn names(d: &DefElem) -> Vec<String> {
    match d.arg.as_deref().and_then(inner) {
        Some(N::List(l)) => l.items.iter().filter_map(string).map(Into::into).collect(),
        _ => Vec::new(),
    }
}

fn relation(names: &[String]) -> SqlResult<TableName> {
    let (schema, name) = match names {
        [n] => (None, n),
        [s, n] => (Some(s.clone()), n),
        _ => return Err(SqlError::unsupported("a relation name with its database")),
    };
    Ok(TableName {
        schema,
        name: name.clone(),
        only: false,
        position: None,
    })
}

fn owned(names: &[String]) -> SqlResult<OwnedBy> {
    match names {
        [none] if none == "none" => Ok(OwnedBy::None),
        [] | [_] => {
            let e = SqlError::new(SqlState::SYNTAX_ERROR, "invalid OWNED BY option");
            Err(e.with_hint("Specify OWNED BY table.column or OWNED BY NONE."))
        }
        [table @ .., column] => Ok(OwnedBy::Column(relation(table)?, column.clone())),
    }
}
