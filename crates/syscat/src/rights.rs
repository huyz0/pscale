//! What a role may do to an object (`acl.c`). A database has one user, who may do everything. The
//! roles that every database has beside it, which nobody can be, have what they are recorded with,
//! and any other number has what everyone has.

mod lists;
mod schemas;

use std::sync::OnceLock;

use pscale_exec::error::{ExecError, Result, SqlState};
use pscale_exec::scalar::regs::Names;
use pscale_exec::types::{Datum, TypeKind};

use crate::files;
use crate::made::{self, relations::SYSTEM_COLUMNS, sequences};
use crate::names::Path;
use crate::objects::{self, OWNER};
use lists::{Lists, is_catalog, listed, recorded_columns};

/// The kinds of object, each with the rights that there are to it: their names, their letters and
/// what everyone has unless the object says otherwise.
struct Kind {
    what: Of,
    rights: &'static [(&'static str, u8)],
    everyone: &'static str,
}

/// What an object is found in.
#[derive(Clone, Copy, PartialEq)]
enum Of {
    Table,
    Sequence,
    Column,
    AnyColumn,
    Database,
    Function,
    Language,
    Schema,
    Tablespace,
    Type,
    Wrapper,
    Server,
    Parameter,
}

const COLUMN: &[(&str, u8)] = &[
    ("SELECT", b'r'),
    ("INSERT", b'a'),
    ("UPDATE", b'w'),
    ("REFERENCES", b'x'),
];
const USAGE: &[(&str, u8)] = &[("USAGE", b'U')];

/// The kind that the function `oid` is about.
fn kind(oid: u32) -> Option<Kind> {
    let (what, rights, everyone): (Of, &[(&str, u8)], _) = match oid {
        1922..=1927 => {
            let all = &[
                ("SELECT", b'r'),
                ("INSERT", b'a'),
                ("UPDATE", b'w'),
                ("DELETE", b'd'),
                ("TRUNCATE", b'D'),
                ("REFERENCES", b'x'),
                ("TRIGGER", b't'),
                ("MAINTAIN", b'm'),
                // Once there was such a right; nobody has it.
                ("RULE", 0),
            ];
            (Of::Table, all, "")
        }
        2181..=2186 => {
            let all = &[("USAGE", b'U'), ("SELECT", b'r'), ("UPDATE", b'w')];
            (Of::Sequence, all, "")
        }
        3012..=3023 => (Of::Column, COLUMN, ""),
        3024..=3029 => (Of::AnyColumn, COLUMN, ""),
        2250..=2255 => {
            let all = &[
                ("CREATE", b'C'),
                ("TEMPORARY", b'T'),
                ("TEMP", b'T'),
                ("CONNECT", b'c'),
            ];
            (Of::Database, all, "Tc")
        }
        2256..=2261 => (Of::Function, &[("EXECUTE", b'X')], "X"),
        2262..=2267 => (Of::Language, USAGE, "U"),
        2268..=2273 => (Of::Schema, &[("CREATE", b'C'), ("USAGE", b'U')], ""),
        2390..=2395 => (Of::Tablespace, &[("CREATE", b'C')], ""),
        3000..=3005 => (Of::Wrapper, USAGE, ""),
        3006..=3011 => (Of::Server, USAGE, ""),
        3138..=3143 => (Of::Type, USAGE, "U"),
        6205..=6207 => (Of::Parameter, &[("SET", b's'), ("ALTER SYSTEM", b'A')], ""),
        _ => return None,
    };
    Some(Kind {
        what,
        rights,
        everyone,
    })
}

/// One right that is asked about: its letter, and whether it is to be able to give it to others.
type Right = (u8, bool);

/// `convert_any_priv_string`: any of these.
///
/// `options` are what may stand behind one that is to be given to others.
fn asked(list: &str, known: &[(&str, u8)], options: &[&str]) -> Result<Vec<Right>> {
    let one = |part: &str| {
        let part = part.trim_matches([' ', '\t', '\n', '\r', '\x0b', '\x0c']);
        let without = |option: &&str| {
            let at = part.len().checked_sub(option.len())?;
            let (name, end) = part.split_at_checked(at)?;
            end.eq_ignore_ascii_case(option).then_some(name)
        };
        let given = options.iter().find_map(without);
        let (name, gives) = (given.unwrap_or(part), given.is_some());
        match known.iter().find(|k| k.0.eq_ignore_ascii_case(name)) {
            Some(k) => Ok((k.1, gives)),
            None => {
                let e = format!("unrecognized privilege type: \"{part}\"");
                Err(ExecError::new(SqlState::InvalidParameterValue, e))
            }
        }
    };
    list.split(',').map(one).collect()
}

fn missing(code: &'static str, what: &str, name: &str) -> ExecError {
    let e = format!("{what} \"{name}\" does not exist");
    ExecError::new(SqlState::Source(code), e)
}

/// The role `oid`, those that it is a member of, and theirs.
fn memberships(oid: u32) -> Vec<u32> {
    let (f, rows) = files::rows("pg_auth_members");
    let [role, member] = ["roleid", "member"].map(|c| f.column(c));
    let given: Vec<_> = rows.map(|r| (r.number(member), r.number(role))).collect();
    let mut all = vec![oid];
    let mut at = 0;
    while let Some(&one) = all.get(at) {
        let more = given.iter().filter(|g| g.0 == one).map(|g| g.1);
        all.extend(more.filter(|r| !all.contains(r)).collect::<Vec<_>>());
        at += 1;
    }
    all
}

/// Whose rights are looked for: a role's and those of the roles that it is a member of.
struct Who(Vec<u32>);

impl Who {
    fn is(&self, name: &str) -> bool {
        let mut roles = self.0.iter();
        roles.any(|r| objects::roles().get(*r).is_some_and(|r| r.name == name))
    }

    /// Whether the list `acl` gives them, or everyone, one of the `rights`.
    fn has(&self, acl: &str, rights: &[Right]) -> bool {
        let mut items = acl.trim_matches(['{', '}']).split(',');
        items.any(|i| {
            let (to, rest) = i.split_once('=').unwrap_or_default();
            let given = rest.split('/').next().unwrap_or_default();
            // None of those that are recorded may be given to others.
            (to.is_empty() || self.is(to))
                && rights
                    .iter()
                    .any(|r| !r.1 && given.bytes().any(|c| c == r.0))
        })
    }

    /// What some roles have to every object, here `oid` (`pg_class_aclmask_ext`,
    /// `pg_namespace_aclmask_ext`).
    fn everywhere(&self, what: Of, oid: u32) -> &'static str {
        let one = |role, rights| if self.is(role) { rights } else { "" };
        match what {
            Of::Table | Of::Sequence | Of::Column | Of::AnyColumn => {
                match (self.is("pg_read_all_data"), self.is("pg_write_all_data")) {
                    (true, _) => "r",
                    (_, true) if is_catalog(oid) => "",
                    (_, true) => "awd",
                    _ => one("pg_maintain", "m"),
                }
            }
            Of::Schema if self.is("pg_read_all_data") => "U",
            Of::Schema => one("pg_write_all_data", "U"),
            _ => "",
        }
    }
}

impl Path {
    /// `has_table_privilege` and its like; `None` if `oid` is no such function.
    pub(crate) fn may(&self, oid: u32, args: &[Datum]) -> Option<Result<Datum>> {
        match oid {
            2705..=2710 => Some(self.has_role(args)),
            3298 | 3299 => Some(self.row_security(args)),
            _ => kind(oid).map(|k| self.has(&k, args)),
        }
    }

    /// The name of role `oid`, if there is one.
    pub(crate) fn role_name(&self, oid: u32) -> Option<&str> {
        match oid {
            OWNER => Some(&self.directory.user),
            _ => objects::roles().get(oid).map(|r| r.name),
        }
    }

    /// The role that is called `name`.
    pub(crate) fn role(&self, name: &str) -> Result<u32> {
        let found = self.directory.role(name);
        found.ok_or_else(|| missing("42704", "role", name))
    }

    /// `pg_has_role`.
    fn has_role(&self, args: &[Datum]) -> Result<Datum> {
        const KNOWN: &[(&str, u8)] = &[("USAGE", b'U'), ("MEMBER", b'C'), ("SET", b's')];
        let (roles, list) = split(args);
        let one = |d: &Datum| match d {
            Datum::Text(name) => self.role(name),
            other => Ok(number(other)),
        };
        let mut roles = roles.iter().map(one).collect::<Result<Vec<_>>>()?;
        let of = roles.pop().unwrap_or_default();
        let who = roles.pop().unwrap_or(OWNER);
        let rights = asked(list, KNOWN, &[" WITH GRANT OPTION", " WITH ADMIN OPTION"])?;
        // Nobody but the user may give a role to others.
        let member = || rights.iter().any(|r| !r.1) && memberships(who).contains(&of);
        Ok(Datum::Bool(who == OWNER || member()))
    }

    /// `row_security_active`: no table has any.
    fn row_security(&self, args: &[Datum]) -> Result<Datum> {
        if let Some(Datum::Text(name)) = args.first() {
            self.find(TypeKind::Regclass, name)?;
        }
        Ok(Datum::Bool(false))
    }

    fn has(&self, kind: &Kind, args: &[Datum]) -> Result<Datum> {
        let (objects, list) = split(args);
        let sub = usize::from(kind.what == Of::Column);
        let (who, objects) = objects.split_at(objects.len().saturating_sub(1 + sub));
        let who = match who.first() {
            None => OWNER,
            Some(Datum::Text(name)) if &**name == "public" => 0,
            Some(Datum::Text(name)) => self.role(name)?,
            Some(other) => number(other),
        };
        let oid = match objects.first() {
            // A setting has no number, and may be one that nobody has set yet.
            _ if kind.what == Of::Parameter => 0,
            Some(Datum::Text(name)) => self.object(kind.what, name)?,
            Some(other) => number(other),
            None => 0,
        };
        let column = match objects.get(1) {
            Some(Datum::Text(name)) => self.column(oid, name)?,
            Some(Datum::Int2(n)) => (*n).into(),
            _ => 0,
        };
        let rights = asked(list, kind.rights, &[" WITH GRANT OPTION"])?;
        let is_relation = matches!(
            kind.what,
            Of::Table | Of::Sequence | Of::AnyColumn | Of::Column
        );
        if is_relation && !self.is_relation(oid)
            || kind.what == Of::Column && !self.has_column(oid, column)
        {
            return Ok(Datum::Null);
        }
        if kind.what == Of::Sequence && !self.is_sequence(oid) {
            return Err(self.no_sequence(oid, objects.first()));
        }
        if who == OWNER {
            return Ok(Datum::Bool(rights.iter().any(|r| r.0 != 0)));
        }
        let Some(acl) = self.acl(kind.what, oid) else {
            // A number that was given as one is of nothing; as text it had to be of something.
            if let (Of::Function, Some(Datum::Text(_))) = (kind.what, objects.first()) {
                let e = format!("function with OID {oid} does not exist");
                return Err(ExecError::new(SqlState::Source("42704"), e));
            }
            return Ok(Datum::Null);
        };
        let roles = memberships(who);
        if kind.what == Of::Schema
            && self
                .owner_of_schema(oid)
                .is_some_and(|o| roles.contains(&o))
        {
            return Ok(Datum::Bool(true));
        }
        let who = Who(roles);
        let one_of = |all: &str| rights.iter().any(|r| !r.1 && all.bytes().any(|c| c == r.0));
        let given = match acl {
            Some(list) => who.has(list, &rights),
            None => one_of(kind.everyone),
        };
        let mut columns = recorded_columns(oid).iter();
        let by_column = match kind.what {
            Of::Column => columns.any(|c| c.0 == column && who.has(c.2, &rights)),
            Of::AnyColumn => columns.any(|c| who.has(c.2, &rights)),
            _ => false,
        };
        let anyway = one_of(who.everywhere(kind.what, oid));
        Ok(Datum::Bool(given || by_column || anyway))
    }

    /// The object that a name stands for.
    fn object(&self, what: Of, name: &str) -> Result<u32> {
        let found = match what {
            Of::Table | Of::Sequence | Of::Column | Of::AnyColumn => {
                return self.find(TypeKind::Regclass, name);
            }
            Of::Function => return self.function(name),
            Of::Type => return self.find(TypeKind::Regtype, name),
            Of::Schema => (self.directory.schema(name), "3F000", "schema"),
            Of::Database => {
                let own = name == self.directory.database;
                (own.then_some(0), "3D000", "database")
            }
            Of::Language => (by_name("pg_language", "lanname", name), "42704", "language"),
            Of::Tablespace => {
                let found = by_name("pg_tablespace", "spcname", name);
                (found, "42704", "tablespace")
            }
            Of::Wrapper => (None, "42704", "foreign-data wrapper"),
            Of::Server => (None, "42704", "server"),
            Of::Parameter => (Some(0), "", ""),
        };
        found.0.ok_or_else(|| missing(found.1, found.2, name))
    }

    fn function(&self, name: &str) -> Result<u32> {
        // `regprocedurein` takes a number too.
        match name.parse() {
            Ok(oid) => Ok(oid),
            Err(_) => self.with_arguments(TypeKind::Regprocedure, name),
        }
    }

    fn is_relation(&self, oid: u32) -> bool {
        self.directory.named_relation(oid, &[], |_, _, _| ())
    }

    fn is_sequence(&self, oid: u32) -> bool {
        let catalog = self.directory.seen();
        catalog.is_some_and(|c| c.sequence_by_id(oid).is_some())
    }

    /// What is said of relation `oid`, which is no sequence, by the name that the call has for it.
    fn no_sequence(&self, oid: u32, by: Option<&Datum>) -> ExecError {
        let mut name = String::new();
        self.directory
            .named_relation(oid, &[], |_, n, _| name.push_str(n));
        if let Some(Datum::Text(written)) = by {
            name = written.to_string();
        }
        let e = format!("\"{name}\" is not a sequence");
        ExecError::new(SqlState::Source("42809"), e)
    }

    /// The number of the column `name` of relation `oid`, 0 if there is no such relation.
    fn column(&self, oid: u32, name: &str) -> Result<i32> {
        let recorded = recorded_columns(oid).iter().find(|c| c.1 == name);
        if let Some(c) = recorded {
            return Ok(c.0);
        }
        let mut of = String::new();
        let there = self
            .directory
            .named_relation(oid, &[], |_, n, _| of.push_str(n));
        if !there {
            return Ok(0);
        }
        let catalog = self.directory.seen();
        let table = catalog.as_ref().and_then(|c| c.table_of(oid));
        let system = SYSTEM_COLUMNS.iter().find(|c| c.1 == name);
        let system = system.map(|c| i32::from(c.0));
        if self.is_sequence(oid) {
            let own = sequences::COLUMNS.iter().position(|c| c.0 == name);
            if let Some(n) = own.map(|i| i as i32 + 1).or(system) {
                return Ok(n);
            }
        } else if let Some(t) = table.filter(|t| t.def.id != oid) {
            let index = made::indexes(t).find(|i| i.id == oid);
            let names = |i: made::Index<'_>| {
                let mut all = i.columns.iter();
                all.position(|c| *t.def.columns[*c].name == *name)
            };
            if let Some(at) = index.and_then(names) {
                return Ok(at as i32 + 1);
            }
        } else if let Some(t) = table {
            let own = t.attributes().find(|(_, c)| &*c.name == name);
            if let Some(n) = own.map(|(i, _)| t.attnum(i).into()).or(system) {
                return Ok(n);
            }
        }
        let view = catalog.as_ref().and_then(|c| c.view_with(oid));
        let own = view.and_then(|v| v.columns.iter().position(|c| &*c.name == name));
        if let Some(at) = own {
            return Ok(at as i32 + 1);
        }
        let e = format!("column \"{name}\" of relation \"{of}\" does not exist");
        Err(ExecError::new(SqlState::Source("42703"), e))
    }

    fn has_column(&self, oid: u32, column: i32) -> bool {
        if recorded_columns(oid).iter().any(|c| c.0 == column) {
            return true;
        }
        let within = |last: usize| {
            column != 0 && (-(SYSTEM_COLUMNS.len() as i32)..=last as i32).contains(&column)
        };
        if self.is_sequence(oid) {
            return within(sequences::COLUMNS.len());
        }
        let catalog = self.directory.seen();
        if let Some(v) = catalog.as_ref().and_then(|c| c.view_with(oid)) {
            return (1..=v.columns.len() as i32).contains(&column);
        }
        let table = catalog.as_ref().and_then(|c| c.table_of(oid));
        table.is_some_and(|t| {
            if let Some(i) = made::indexes(t).find(|i| i.id == oid) {
                return (1..=i.columns.len() as i32).contains(&column);
            }
            // A dropped one has no rights.
            let mut own = t.attributes().filter(|(_, c)| !c.is_hidden());
            within(0) || own.any(|(i, _)| i32::from(t.attnum(i)) == column)
        })
    }

    /// The list of rights to an object, `Some(None)` if nobody has given or taken any and `None` if
    /// there is no such object.
    fn acl(&self, what: Of, oid: u32) -> Option<Option<&'static str>> {
        static TABLES: OnceLock<Lists> = OnceLock::new();
        static FUNCTIONS: OnceLock<Lists> = OnceLock::new();
        static SCHEMAS: OnceLock<Lists> = OnceLock::new();
        let (there, list) = match what {
            Of::Table | Of::Sequence | Of::Column | Of::AnyColumn => {
                (true, listed(("pg_class", "relacl"), &TABLES, oid))
            }
            Of::Function => {
                let there = objects::functions().get(oid).is_some();
                (there, listed(("pg_proc", "proacl"), &FUNCTIONS, oid))
            }
            Of::Schema => {
                let there = self.directory.schema_name(oid).is_some();
                let list = match self.own_schema(oid) {
                    // The owner is seen to apart.
                    Some(s) => s.open.then_some("{=U/}"),
                    None => listed(("pg_namespace", "nspacl"), &SCHEMAS, oid),
                };
                (there, list)
            }
            Of::Type => {
                let there = objects::types().get(oid).is_some() || self.directory.has_rows(oid);
                (there, None)
            }
            Of::Language => (by_number("pg_language", oid), None),
            Of::Tablespace => (by_number("pg_tablespace", oid), None),
            Of::Database => (true, None),
            Of::Parameter => (true, None),
            Of::Wrapper | Of::Server => (false, None),
        };
        there.then_some(list)
    }
}

/// The arguments before the last, and the last, a list of rights.
fn split(args: &[Datum]) -> (&[Datum], &str) {
    match args {
        [before @ .., Datum::Text(list)] => (before, list),
        _ => (args, ""),
    }
}

fn number(d: &Datum) -> u32 {
    match d {
        Datum::Oid(v) => *v,
        _ => 0,
    }
}

fn by_name(file: &str, column: &str, wanted: &str) -> Option<u32> {
    let (f, mut rows) = files::rows(file);
    let [oid, name] = ["oid", column].map(|c| f.column(c));
    rows.find(|r| r.text(name) == wanted).map(|r| r.number(oid))
}

fn by_number(file: &str, wanted: u32) -> bool {
    let (f, mut rows) = files::rows(file);
    let oid = f.column("oid");
    rows.any(|r| r.number(oid) == wanted)
}
