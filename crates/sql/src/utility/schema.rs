//! `CREATE`, `DROP` and `ALTER SCHEMA`, and `ALTER ... SET SCHEMA`.

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{
    AlterObjectSchemaStmt, AlterOwnerStmt, CreateSchemaStmt, DropBehavior, DropStmt, Node,
    ObjectType, RoleSpec, RoleSpecType, Token,
};

use super::alter::rename::{self, Kind};
use super::define::{TableName, table_name};
use super::{Utility, utility};
use crate::bind::string;
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ffi;
use crate::parse::parse;

/// `CREATE SCHEMA`.
#[derive(Clone, Debug, PartialEq)]
pub struct CreateSchema {
    /// Its name; none for that of its owner.
    pub name: Option<String>,
    /// `IF NOT EXISTS`.
    pub if_not_exists: bool,
    /// `AUTHORIZATION`.
    pub owner: Owner,
    /// What is made in it.
    elements: Vec<Node>,
    /// Its text, behind as many spaces as there are characters before it.
    sql: String,
}

/// Whose something is to be.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Owner {
    /// The session's user.
    Me,
    /// This role.
    Role(String),
}

/// `DROP SCHEMA`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DropSchema {
    /// The schemas.
    pub names: Vec<String>,
    /// `IF EXISTS`.
    pub if_exists: bool,
    /// `CASCADE`.
    pub cascade: bool,
}

/// `ALTER SCHEMA`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlterSchema {
    /// The schema.
    pub name: String,
    /// What changes.
    pub change: SchemaChange,
}

/// What `ALTER SCHEMA` changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SchemaChange {
    /// `RENAME TO`.
    Name(String),
    /// `OWNER TO`.
    Owner(Owner),
}

/// `ALTER ... SET SCHEMA` of a relation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetSchema {
    /// The relation.
    pub relation: TableName,
    /// What the command calls it.
    pub of: Kind,
    /// `IF EXISTS`.
    pub if_exists: bool,
    /// Where it goes.
    pub to: String,
}

impl Owner {
    pub(super) fn of(role: &RoleSpec) -> Owner {
        match RoleSpecType::try_from(role.roletype) {
            Ok(RoleSpecType::RolespecCstring) => Owner::Role(role.rolename.clone()),
            Ok(RoleSpecType::RolespecPublic) => Owner::Role("public".into()),
            _ => Owner::Me,
        }
    }
}

impl CreateSchema {
    /// The commands that make what is in it, now that it is called `name`: tables before what may read
    /// them (`transformCreateSchemaStmtElements`). Its text was read with `standard_conforming_strings`.
    pub fn elements(&self, name: &str, strings: bool) -> SqlResult<Vec<Element<'_>>> {
        if self.elements.is_empty() {
            return Ok(Vec::new());
        }
        let mut all = Vec::with_capacity(self.elements.len());
        for e in &self.elements {
            let (rank, of) = match &e.node {
                Some(N::CreateSeqStmt(s)) => (0, s.sequence.as_ref()),
                Some(N::CreateStmt(t)) => (1, t.relation.as_ref()),
                Some(N::ViewStmt(v)) => (2, v.view.as_ref()),
                Some(N::IndexStmt(i)) => (3, i.relation.as_ref()),
                _ => return Err(SqlError::unsupported("this in CREATE SCHEMA")),
            };
            let schema = of.map_or("", |of| &*of.schemaname);
            if !schema.is_empty() && schema != name {
                let e = format!(
                    "CREATE specifies a schema ({schema}) different from the one being created ({name})"
                );
                return Err(SqlError::new(SqlState::INVALID_SCHEMA_DEFINITION, e));
            }
            all.push(rank);
        }
        let mut starts = starts(&self.sql, strings);
        // The first is the schema's own.
        if starts.len() != all.len() + 1 {
            return Err(SqlError::internal("CREATE SCHEMA in other parts than read"));
        }
        starts.push(self.sql.len());
        let texts = starts.windows(2).skip(1);
        let part = |(rank, at): (i32, &[usize])| Element {
            sql: &self.sql,
            of: at[0]..at[1],
            rank,
            strings,
        };
        let mut all: Vec<_> = all.into_iter().zip(texts).map(part).collect();
        all.sort_by_key(|e| e.rank);
        Ok(all)
    }
}

/// A command in a `CREATE SCHEMA`.
#[derive(Clone, Debug)]
pub struct Element<'a> {
    sql: &'a str,
    of: std::ops::Range<usize>,
    rank: i32,
    strings: bool,
}

impl Element<'_> {
    /// The command, of what is in schema `name`.
    pub fn read(&self, name: &str) -> SqlResult<Utility> {
        let lost = || SqlError::internal("a part of CREATE SCHEMA that is no command");
        // Errors have their places in the whole text.
        let before = self.sql[..self.of.start].chars().count();
        let text = " ".repeat(before) + &self.sql[self.of.clone()];
        let mut raw = parse(&text, self.strings)?.pop().ok_or_else(lost)?;
        let of = match raw.stmt.as_mut().and_then(|s| s.node.as_mut()) {
            Some(N::CreateSeqStmt(s)) => s.sequence.as_mut(),
            Some(N::CreateStmt(t)) => t.relation.as_mut(),
            Some(N::ViewStmt(v)) => v.view.as_mut(),
            Some(N::IndexStmt(i)) => i.relation.as_mut(),
            _ => None,
        };
        of.ok_or_else(lost)?.schemaname = name.to_string();
        utility(&raw, &text)?.ok_or_else(lost)
    }
}

/// Where the commands in `sql`, a `CREATE SCHEMA`, start: at each `CREATE`, a reserved word, that is no
/// label.
fn starts(sql: &str, strings: bool) -> Vec<usize> {
    let tokens = ffi::scan(sql, strings).unwrap_or_default();
    let comment = |n: i32| n == Token::SqlComment as i32 || n == Token::CComment as i32;
    let (mut last, mut starts) = (0, Vec::new());
    for t in tokens.iter().filter(|t| !comment(t.token)) {
        let label = last == Token::As as i32 || last == Token::Ascii46 as i32;
        if t.token == Token::Create as i32 && !label {
            starts.push(t.start as usize);
        }
        last = t.token;
    }
    starts
}

pub(super) fn create(c: &CreateSchemaStmt, sql: &str, text: &str) -> CreateSchema {
    CreateSchema {
        name: (!c.schemaname.is_empty()).then(|| c.schemaname.clone()),
        if_not_exists: c.if_not_exists,
        owner: c.authrole.as_ref().map_or(Owner::Me, Owner::of),
        sql: match c.schema_elts.is_empty() {
            true => String::new(),
            false => {
                let at = text.as_ptr() as usize - sql.as_ptr() as usize;
                " ".repeat(sql[..at].chars().count()) + text
            }
        },
        elements: c.schema_elts.clone(),
    }
}

pub(super) fn drop(d: &DropStmt) -> DropSchema {
    let names = d.objects.iter().filter_map(string);
    DropSchema {
        names: names.map(str::to_string).collect(),
        if_exists: d.missing_ok,
        cascade: d.behavior == DropBehavior::DropCascade as i32,
    }
}

/// `ALTER ... OWNER TO` of what is no relation.
pub(super) fn owner(a: &AlterOwnerStmt) -> SqlResult<AlterSchema> {
    let name = match (ObjectType::try_from(a.object_type), &a.object) {
        (Ok(ObjectType::ObjectSchema), Some(o)) => string(o),
        _ => None,
    };
    match (name, &a.newowner) {
        (Some(name), Some(to)) => Ok(AlterSchema {
            name: name.to_string(),
            change: SchemaChange::Owner(Owner::of(to)),
        }),
        _ => Err(SqlError::unsupported("this ALTER ... OWNER TO")),
    }
}

pub(super) fn set(a: &AlterObjectSchemaStmt, sql: &str) -> SqlResult<SetSchema> {
    Ok(SetSchema {
        of: rename::kind(a.object_type)?,
        relation: table_name(sql, a.relation.as_ref())?,
        if_exists: a.missing_ok,
        to: a.newschema.clone(),
    })
}

/// Whether a node is a schema's.
pub(super) fn is_schema(of: i32) -> bool {
    ObjectType::try_from(of) == Ok(ObjectType::ObjectSchema)
}
