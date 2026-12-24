//! Objects by the names a session gives them and back (`regproc.c`, `namespace.c`,
//! `format_type.c`).

use std::sync::Arc;

use pscale_exec::error::{ExecError, Result, SqlState};
use pscale_exec::func::quote_ident;
use pscale_exec::scalar::Style;
use pscale_exec::scalar::regs::{DEFAULT_PARSER, Names};
use pscale_exec::types::{Datum, TypeKind};
use pscale_sql::SqlError;
use pscale_sql::qualified::qualified;
use pscale_sql::types::{resolve_type_name, written};

use crate::directory::{Directory, schema};
use crate::objects::{self, OWNER, Object, Objects, PG_CATALOG};
use crate::split::{arguments, before_arguments};

/// `FUNC_MAX_ARGS`.
const MAX_ARGUMENTS: usize = 100;

/// A session's names under one `search_path`.
#[derive(Debug)]
pub struct Path {
    pub(crate) directory: Arc<Directory>,
    /// The schemas that are there, in the order they are searched in.
    pub(crate) schemas: Vec<u32>,
    /// Whether `pg_catalog` is among them though the path does not say so.
    pub(crate) implicit: bool,
}

/// Where an object is looked for, and its name.
struct Wanted {
    schemas: Vec<u32>,
    name: String,
}

impl Path {
    /// The names of `directory` for a session with this `search_path`, whose `$user` is replaced.
    pub fn new(directory: Arc<Directory>, search_path: &[String]) -> Path {
        let mut schemas = Vec::with_capacity(search_path.len() + 1);
        for name in search_path {
            if let Some(oid) = schema(name)
                && !schemas.contains(&oid)
            {
                schemas.push(oid);
            }
        }
        let implicit = !schemas.contains(&PG_CATALOG);
        if implicit {
            schemas.insert(0, PG_CATALOG);
        }
        Path {
            directory,
            schemas,
            implicit,
        }
    }

    /// `DeconstructQualifiedName`.
    fn wanted(&self, names: &[String]) -> Result<Wanted> {
        let (schemas, name) = match names {
            [name] => (self.schemas.clone(), name),
            [s, name] => (schema(s).into_iter().collect(), name),
            [db, s, name] if *db == self.directory.database => {
                (schema(s).into_iter().collect(), name)
            }
            [_, _, _] => {
                let e = format!(
                    "cross-database references are not implemented: {}",
                    names.join(".")
                );
                return Err(ExecError::new(SqlState::FeatureNotSupported, e));
            }
            _ => {
                let e = format!(
                    "improper qualified name (too many dotted names): {}",
                    names.join(".")
                );
                return Err(ExecError::new(SqlState::SyntaxError, e));
            }
        };
        Ok(Wanted {
            schemas,
            name: name.clone(),
        })
    }

    /// The first object of this name on the way, of those no two of which share a schema.
    fn first(all: &Objects, w: &Wanted) -> Option<u32> {
        let mut schemas = w.schemas.iter();
        schemas.find_map(|&s| {
            let found = all.named(&w.name).find(|o| o.schema == s);
            found.map(|o| o.oid)
        })
    }

    /// `FuncnameGetCandidates` and `OpernameGetCandidates`: those of this name, but for one that
    /// another with the same arguments stands before.
    fn candidates(all: &'static Objects, w: &Wanted) -> Vec<&'static Object> {
        let mut found: Vec<&Object> = Vec::new();
        for &s in &w.schemas {
            for o in all.named(&w.name).filter(|o| o.schema == s) {
                if !found.iter().any(|f| f.args == o.args) {
                    found.push(o);
                }
            }
        }
        found
    }

    /// `RangeVarGetRelid`.
    fn relation(&self, names: &[String]) -> Result<u32> {
        let w = match names {
            [db, _, _] if *db != self.directory.database => {
                let e = format!(
                    "cross-database references are not implemented: \"{}\"",
                    names.join(".")
                );
                return Err(ExecError::new(SqlState::FeatureNotSupported, e));
            }
            [_] | [_, _] | [_, _, _] => self.wanted(names)?,
            _ => {
                let e = format!(
                    "improper relation name (too many dotted names): {}",
                    names.join(".")
                );
                return Err(ExecError::new(SqlState::SyntaxError, e));
            }
        };
        let found = self.directory.relation(&w.schemas, &w.name);
        found.ok_or_else(|| {
            let e = format!("relation \"{}\" does not exist", names.join("."));
            ExecError::new(SqlState::UndefinedTable, e)
        })
    }

    /// The type that `text` names (`parseTypeString`).
    fn named_type(&self, text: &str) -> Result<u32> {
        let t = written::read(text).map_err(refused)?;
        let mut name = t.names.join(".");
        if t.array {
            name.push_str("[]");
        }
        let w = self.wanted(&t.names)?;
        if let [.., s, _] = &t.names[..]
            && schema(s).is_none()
        {
            return Err(no_schema(s));
        }
        let types = objects::types();
        let found = Self::first(types, &w).and_then(|oid| match t.array {
            true => Some(types.get(oid)?.element_and_array().1).filter(|&oid| oid != 0),
            false => Some(oid),
        });
        let oid = found.ok_or_else(|| {
            let e = format!("type \"{name}\" does not exist");
            ExecError::new(SqlState::UndefinedObject, e)
        })?;
        if !t.modifiers.is_empty() {
            let schema = t.names.len().checked_sub(2).map(|i| &*t.names[i]);
            resolve_type_name(schema, &w.name, &t.modifiers, false).map_err(refused)?;
        }
        Ok(oid)
    }

    /// `regprocedurein` and `regoperatorin`.
    fn with_arguments(&self, kind: TypeKind, s: &str) -> Result<u32> {
        let bad = |e: &str| ExecError::new(SqlState::InvalidTextRepresentation, e);
        let is_operator = kind == TypeKind::Regoperator;
        let split = before_arguments(s);
        let (name, rest) = split.ok_or_else(|| bad("expected a left parenthesis"))?;
        let names = names(name)?;
        let mut types = Vec::new();
        for t in arguments(rest).map_err(bad)? {
            let none = is_operator && t.eq_ignore_ascii_case("none");
            let oid = if none { 0 } else { self.named_type(t)? };
            if types.len() == MAX_ARGUMENTS {
                return Err(ExecError::new(
                    SqlState::Source("54023"),
                    "too many arguments",
                ));
            }
            types.push(oid);
        }
        let all = if is_operator {
            let (code, message, hint) = match types.len() {
                0 | 3.. => (
                    "54023",
                    "too many arguments",
                    "Provide two argument types for operator.",
                ),
                1 => (
                    "42P02",
                    "missing argument",
                    "Use NONE to denote the missing argument of a unary operator.",
                ),
                2 => ("", "", ""),
            };
            if !code.is_empty() {
                let e = ExecError::new(SqlState::Source(code), message);
                return Err(e.with_hint(hint));
            }
            objects::operators()
        } else {
            objects::functions()
        };
        let candidates = Self::candidates(all, &self.wanted(&names)?);
        let found = candidates
            .iter()
            .find(|o| o.arguments().eq(types.iter().copied()));
        found.map(|o| o.oid).ok_or_else(|| undefined(kind, s))
    }

    /// `regprocin` and `regoperin`.
    fn only(&self, kind: TypeKind, s: &str) -> Result<u32> {
        let (all, what) = match kind {
            TypeKind::Regoper => (objects::operators(), format!("operator named {s}")),
            _ => (objects::functions(), format!("function named \"{s}\"")),
        };
        match Self::candidates(all, &self.wanted(&names(s)?)?)[..] {
            [] => Err(undefined(kind, s)),
            [one] => Ok(one.oid),
            _ => {
                let e = format!("more than one {what}");
                Err(ExecError::new(SqlState::Source("42725"), e))
            }
        }
    }

    /// The object that `s` names, or the error that `missing` says.
    fn one(&self, all: &Objects, s: &str, missing: impl Fn(&str) -> String) -> Result<u32> {
        let names = names(s)?;
        let found = Self::first(all, &self.wanted(&names)?);
        found.ok_or_else(|| {
            let e = missing(&names.join("."));
            ExecError::new(SqlState::UndefinedObject, e)
        })
    }

    /// Appends the schema of an object and a dot, unless the session finds it without.
    pub(crate) fn push_schema(&self, visible: bool, schema: u32, out: &mut String) {
        if !visible && let Some(s) = objects::schemas().get(schema) {
            out.push_str(&quote_ident(s.name));
            out.push('.');
        }
    }

    /// Whether the session finds `o` by its name (`TypeIsVisible` and its like) and arguments
    /// (`FunctionIsVisible`).
    pub(crate) fn is_visible(&self, all: &Objects, o: &Object, by_arguments: bool) -> bool {
        let mut schemas = self.schemas.iter();
        let found = schemas.find_map(|&s| {
            let mut same = all.named(o.name);
            same.find(|f| f.schema == s && (!by_arguments || f.args == o.args))
        });
        found.is_some_and(|f| f.oid == o.oid)
    }

    /// `format_type_be`: appends what type `oid` is called; false if there is none.
    pub(crate) fn push_type(&self, oid: u32, out: &mut String) -> bool {
        let types = objects::types();
        let Some(t) = types.get(oid) else {
            return false;
        };
        let element = types.get(t.element_and_array().0);
        let t = element.unwrap_or(t);
        let written = match t.oid {
            1560 => "bit",
            16 => "boolean",
            1042 => "character",
            700 => "real",
            701 => "double precision",
            21 => "smallint",
            23 => "integer",
            20 => "bigint",
            1700 => "numeric",
            1186 => "interval",
            1083 => "time without time zone",
            1266 => "time with time zone",
            1114 => "timestamp without time zone",
            1184 => "timestamp with time zone",
            1562 => "bit varying",
            1043 => "character varying",
            114 => "json",
            _ => "",
        };
        if written.is_empty() {
            self.push_schema(self.is_visible(types, t, false), t.schema, out);
            out.push_str(&quote_ident(t.name));
        } else {
            out.push_str(written);
        }
        if element.is_some() {
            out.push_str("[]");
        }
        true
    }

    /// Appends the types of a function's arguments or an operator's operands.
    fn push_arguments(&self, o: &Object, out: &mut String) {
        out.push('(');
        for (i, t) in o.arguments().enumerate() {
            if i > 0 {
                out.push(',');
            }
            if t == 0 {
                out.push_str("NONE");
            } else if !self.push_type(t, out) {
                out.push_str("???");
            }
        }
        out.push(')');
    }
}

/// An error of the grammar or of a type's modifiers.
fn refused(e: SqlError) -> ExecError {
    let code = match e.code {
        pscale_sql::SqlState::SYNTAX_ERROR => SqlState::SyntaxError,
        pscale_sql::SqlState::INVALID_PARAMETER_VALUE => SqlState::InvalidParameterValue,
        pscale_sql::SqlState::UNDEFINED_OBJECT => SqlState::UndefinedObject,
        _ => SqlState::FeatureNotSupported,
    };
    let mut out = ExecError::new(code, e.message);
    if let Some(c) = e.context {
        out = out.with_context(c);
    }
    match e.hint {
        Some(h) => out.with_hint(h),
        None => out,
    }
}

/// `stringToQualifiedNameList`.
fn names(s: &str) -> Result<Vec<String>> {
    qualified(s).ok_or_else(invalid_name)
}

fn invalid_name() -> ExecError {
    ExecError::new(SqlState::Source("42602"), "invalid name syntax")
}

/// No function or operator is called `s`.
fn undefined(kind: TypeKind, s: &str) -> ExecError {
    let e = match kind {
        TypeKind::Regoper | TypeKind::Regoperator => format!("operator does not exist: {s}"),
        _ => format!("function \"{s}\" does not exist"),
    };
    ExecError::new(SqlState::UndefinedFunction, e)
}

fn no_schema(s: &str) -> ExecError {
    let e = format!("schema \"{s}\" does not exist");
    ExecError::new(SqlState::Source("3F000"), e)
}

/// The one name that `s` is, of an object that is in no schema.
fn alone(s: &str) -> Result<String> {
    let mut names = names(s)?;
    match names.len() {
        1 => Ok(names.remove(0)),
        _ => Err(invalid_name()),
    }
}

impl Names for Path {
    fn name(&self, kind: TypeKind, oid: u32, out: &mut String) -> bool {
        let all = match kind {
            TypeKind::Regclass => {
                let directory = &self.directory;
                return directory.named_relation(oid, &self.schemas, |schema, name, visible| {
                    self.push_schema(visible, schema, out);
                    out.push_str(&quote_ident(name));
                });
            }
            TypeKind::Regtype => return self.push_type(oid, out),
            TypeKind::Regrole => {
                if oid == OWNER {
                    out.push_str(&quote_ident(&self.directory.user));
                }
                return oid == OWNER;
            }
            TypeKind::Regnamespace => {
                let found = objects::schemas().get(oid);
                out.push_str(&found.map(|s| quote_ident(s.name)).unwrap_or_default());
                return found.is_some();
            }
            TypeKind::Regproc | TypeKind::Regprocedure => objects::functions(),
            TypeKind::Regoper | TypeKind::Regoperator => objects::operators(),
            TypeKind::Regcollation => objects::collations(),
            TypeKind::Regconfig => objects::configs(),
            TypeKind::Regdictionary => objects::dictionaries(),
            _ => return false,
        };
        let Some(o) = all.get(oid) else {
            return false;
        };
        let with_arguments = matches!(kind, TypeKind::Regprocedure | TypeKind::Regoperator);
        let visible = match kind {
            // One that has the name for itself.
            TypeKind::Regproc | TypeKind::Regoper => {
                let w = Wanted {
                    schemas: self.schemas.clone(),
                    name: o.name.to_string(),
                };
                matches!(Self::candidates(all, &w)[..], [one] if one.oid == oid)
            }
            _ => self.is_visible(all, o, with_arguments),
        };
        self.push_schema(visible, o.schema, out);
        match kind {
            TypeKind::Regoper | TypeKind::Regoperator => out.push_str(o.name),
            _ => out.push_str(&quote_ident(o.name)),
        }
        if with_arguments {
            self.push_arguments(o, out);
        }
        true
    }

    /// `get_ts_parser_oid`.
    fn parser(&self, s: &str) -> Result<u32> {
        let names = names(s)?;
        let w = self.wanted(&names)?;
        if w.schemas.is_empty() {
            return Err(no_schema(&names[names.len() - 2]));
        }
        if w.name == "default" && w.schemas.contains(&PG_CATALOG) {
            return Ok(DEFAULT_PARSER);
        }
        let e = format!("text search parser \"{}\" does not exist", names.join("."));
        Err(ExecError::new(SqlState::UndefinedObject, e))
    }

    fn call(&self, oid: u32, args: &[Datum], style: &Style) -> Result<Datum> {
        self.describe(oid, args, style)
    }

    fn find(&self, kind: TypeKind, s: &str) -> Result<u32> {
        match kind {
            TypeKind::Regclass => self.relation(&names(s)?),
            TypeKind::Regtype => self.named_type(s),
            TypeKind::Regproc | TypeKind::Regoper => self.only(kind, s),
            TypeKind::Regprocedure | TypeKind::Regoperator => self.with_arguments(kind, s),
            TypeKind::Regrole => {
                let name = alone(s)?;
                if name == self.directory.user {
                    return Ok(OWNER);
                }
                let e = format!("role \"{name}\" does not exist");
                Err(ExecError::new(SqlState::UndefinedObject, e))
            }
            TypeKind::Regnamespace => {
                let name = alone(s)?;
                schema(&name).ok_or_else(|| no_schema(&name))
            }
            TypeKind::Regcollation => self.one(objects::collations(), s, |name| {
                format!("collation \"{name}\" for encoding \"UTF8\" does not exist")
            }),
            TypeKind::Regconfig => self.one(objects::configs(), s, |name| {
                format!("text search configuration \"{name}\" does not exist")
            }),
            TypeKind::Regdictionary => self.one(objects::dictionaries(), s, |name| {
                format!("text search dictionary \"{name}\" does not exist")
            }),
            _ => Err(ExecError::unsupported(format!("names of {}", kind.name()))),
        }
    }
}

#[cfg(test)]
mod tests;
