//! `CREATE TABLE` (`parse_utilcmd.c`).

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{ConstrType, Constraint, CreateStmt, Node, OnCommitAction, RangeVar};

use super::foreign::NewForeign;
use super::storage::storage;
use super::syntax;
use crate::bind::{inner, string};
use crate::catalog::ColumnDef;
use crate::error::{SqlError, SqlResult, SqlState, char_position};

mod attrs;
mod column;
mod divide;
mod settle;
pub use column::NewSequence;
pub(super) use column::{column_type, serial, type_schema};
pub use divide::Bound;
pub use settle::NameCheck;

/// Postgres's `INDEX_MAX_KEYS`.
pub(super) const MAX_KEYS: usize = 32;
/// Postgres's `MaxHeapAttributeNumber`.
pub(super) const MAX_COLUMNS: usize = 1600;
/// The names every table's rows already answer to (`SysAtt`).
const SYSTEM_COLUMNS: [&str; 6] = ["tableoid", "cmax", "xmax", "cmin", "xmin", "ctid"];

/// A relation's name as a command wrote it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableName {
    /// Its schema, if written.
    pub schema: Option<String>,
    /// Its name.
    pub name: String,
    /// `ONLY`: without its partitions.
    pub only: bool,
    /// Where it stands in the text, in characters from 1, as errors tell it.
    pub position: Option<u32>,
}

impl std::fmt::Display for TableName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(s) = &self.schema {
            write!(f, "{s}.")?;
        }
        f.write_str(&self.name)
    }
}

/// A `PRIMARY KEY` or `UNIQUE` constraint of a new table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyDef {
    /// The name given.
    pub name: Option<String>,
    /// Its columns by ordinal.
    pub columns: Vec<usize>,
}

/// A `CHECK` constraint of a new table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewCheck {
    /// Its name, given or made up.
    pub name: String,
    /// Its condition, as [`crate::CheckDef`] has it.
    pub expr: String,
    /// `NO INHERIT`.
    pub no_inherit: bool,
}

/// `CREATE TABLE`: its name, and the rest as written, which Postgres reads only once it has
/// looked for the name.
#[derive(Clone, Debug, PartialEq)]
pub struct CreateTable {
    /// The table.
    pub table: TableName,
    /// `IF NOT EXISTS`.
    pub if_not_exists: bool,
    stmt: CreateStmt,
    sql: String,
}

/// What a `CREATE TABLE` defines.
#[derive(Clone, Debug, PartialEq)]
pub struct NewTable<'a> {
    /// Its columns; their defaults follow with [`settle`](Self::settle).
    pub columns: Vec<ColumnDef>,
    /// Its primary key.
    pub primary_key: Option<KeyDef>,
    /// Its `UNIQUE` constraints, less those that repeat an earlier key.
    pub uniques: Vec<KeyDef>,
    /// Its `CHECK` constraints, which follow with [`settle`](Self::settle).
    pub checks: Vec<NewCheck>,
    /// Its foreign keys.
    pub foreign: Vec<NewForeign>,
    /// The sequences of its `serial` and identity columns.
    pub sequences: Vec<NewSequence>,
    /// The group it is to lie in, `WITH (pscale.group = n)`; none if that is left to the server.
    pub group: Option<u64>,
    /// The first feature not supported.
    refused: Option<SqlError>,
    /// The `CHECK` constraints as written.
    conditions: Vec<&'a Constraint>,
    table: &'a str,
    stmt: &'a CreateStmt,
    sql: &'a str,
}

pub(super) fn table_name(sql: &str, r: Option<&RangeVar>) -> SqlResult<TableName> {
    let r = r.ok_or_else(|| SqlError::internal("a command without its table"))?;
    if !r.catalogname.is_empty() {
        return Err(SqlError::unsupported("a table name with its database"));
    }
    match r.relpersistence.as_str() {
        "t" => return Err(SqlError::unsupported("a temporary table")),
        "u" => return Err(SqlError::unsupported("an unlogged table")),
        _ => {}
    }
    Ok(TableName {
        schema: (!r.schemaname.is_empty()).then(|| r.schemaname.clone()),
        name: r.relname.clone(),
        only: !r.inh,
        position: char_position(sql, r.location),
    })
}

/// The error of an `ON COMMIT`, which only a temporary table can have.
pub(super) fn on_commit(action: i32) -> Option<SqlError> {
    let none = [
        OnCommitAction::Undefined as i32,
        OnCommitAction::OncommitNoop as i32,
    ];
    let e = "ON COMMIT can only be used on temporary tables";
    (!none.contains(&action)).then(|| SqlError::new(SqlState::INVALID_TABLE_DEFINITION, e))
}

/// What a `CREATE TABLE` collects while its elements are read.
pub(super) struct Reader<'a> {
    sql: &'a str,
    table: &'a str,
    /// How many columns the table has already.
    before: usize,
    pub(super) columns: Vec<ColumnDef>,
    /// Key constraints in the order written, with whether each is the primary key.
    pub(super) keys: Vec<(bool, &'a Constraint, Vec<String>)>,
    pub(super) checks: Vec<&'a Constraint>,
    pub(super) foreign: Vec<NewForeign>,
    pub(super) sequences: Vec<NewSequence>,
    /// The first feature not supported: refused only if nothing else is wrong.
    pub(super) refused: Option<SqlError>,
}

impl<'a> Reader<'a> {
    /// Of columns that `table`, which has `before` already, is to have; `sql` holds them.
    pub(super) fn new(sql: &'a str, table: &'a str, before: usize) -> Self {
        Reader {
            sql,
            table,
            before,
            columns: Vec::new(),
            keys: Vec::new(),
            checks: Vec::new(),
            foreign: Vec::new(),
            sequences: Vec::new(),
            refused: None,
        }
    }

    fn refuse(&mut self, feature: &str) {
        self.refused
            .get_or_insert_with(|| SqlError::unsupported(feature));
    }

    /// A constraint of the table, or of `column` with what follows it of when it is tested.
    fn constraint(
        &mut self,
        k: &'a Constraint,
        column: Option<&str>,
        (deferrable, deferred): (bool, bool),
    ) -> SqlResult<()> {
        let feature = match ConstrType::try_from(k.contype) {
            Ok(t @ (ConstrType::ConstrPrimary | ConstrType::ConstrUnique)) => {
                let keys = match column {
                    Some(name) => vec![name.to_string()],
                    None => { k.keys.iter().filter_map(string) }
                        .map(Into::into)
                        .collect(),
                };
                self.keys.push((t == ConstrType::ConstrPrimary, k, keys));
                if k.deferrable || deferrable {
                    "a deferrable constraint"
                } else if k.nulls_not_distinct {
                    "NULLS NOT DISTINCT"
                } else if !k.including.is_empty() {
                    "INCLUDE"
                } else if !k.indexspace.is_empty() {
                    "TABLESPACE"
                } else if !k.options.is_empty() {
                    "index storage parameters"
                } else {
                    return Ok(());
                }
            }
            Ok(ConstrType::ConstrCheck) => {
                self.checks.push(k);
                return Ok(());
            }
            Ok(ConstrType::ConstrForeign) => {
                let mut new = NewForeign::read(k, self.sql, column)?;
                new.deferrable |= deferrable;
                new.deferred |= deferred;
                self.foreign.push(new);
                return Ok(());
            }
            Ok(ConstrType::ConstrExclusion) => "EXCLUDE",
            Ok(ConstrType::ConstrGenerated) => "a generated column",
            // One that says when the constraint before it is checked.
            _ => return Ok(()),
        };
        self.refuse(feature);
        Ok(())
    }

    /// `transformIndexConstraints`: the keys by ordinal, one per set of columns.
    fn resolve_keys(&mut self) -> SqlResult<(Option<KeyDef>, Vec<KeyDef>)> {
        let mut primary: Option<KeyDef> = None;
        let mut uniques = Vec::new();
        'keys: for (is_primary, k, names) in std::mem::take(&mut self.keys) {
            let kind = if is_primary { "primary key" } else { "unique" };
            if is_primary && primary.is_some() {
                return Err(SqlError::at(
                    SqlState::INVALID_TABLE_DEFINITION,
                    format!(
                        "multiple primary keys for table \"{}\" are not allowed",
                        self.table
                    ),
                    self.sql,
                    k.location,
                ));
            }
            let mut columns = Vec::with_capacity(names.len());
            for n in &names {
                let i = self.columns.iter().position(|c| *c.name == **n);
                if i.is_none() && SYSTEM_COLUMNS.contains(&&**n) {
                    let e = if is_primary {
                        SqlError::new(
                            SqlState::FEATURE_NOT_SUPPORTED,
                            format!("cannot alter system column \"{n}\""),
                        )
                    } else {
                        on_system_column()
                    };
                    self.refused.get_or_insert(e);
                    continue 'keys;
                }
                let i = i.ok_or_else(|| {
                    SqlError::at(
                        SqlState::UNDEFINED_COLUMN,
                        format!("column \"{n}\" named in key does not exist"),
                        self.sql,
                        k.location,
                    )
                })?;
                if columns.contains(&i) {
                    return Err(SqlError::at(
                        SqlState::DUPLICATE_COLUMN,
                        format!("column \"{n}\" appears twice in {kind} constraint"),
                        self.sql,
                        k.location,
                    ));
                }
                self.columns[i].not_null |= is_primary;
                columns.push(i);
            }
            if columns.len() > MAX_KEYS {
                return Err(too_many_keys());
            }
            let key = KeyDef {
                name: (!k.conname.is_empty()).then(|| k.conname.clone()),
                columns,
            };
            if is_primary {
                primary = Some(key);
            } else {
                uniques.push(key);
            }
        }
        // The primary key comes first; a key with an earlier one's columns only lends its name.
        let mut kept: Vec<KeyDef> = Vec::with_capacity(uniques.len());
        for key in uniques {
            let earlier = primary.iter_mut().chain(&mut kept);
            match { earlier }.find(|e| e.columns == key.columns) {
                Some(e) => e.name = e.name.take().or(key.name),
                None => kept.push(key),
            }
        }
        Ok((primary, kept))
    }
}

/// `DefineIndex` on `ctid` and its kin.
pub fn on_system_column() -> SqlError {
    SqlError::new(
        SqlState::FEATURE_NOT_SUPPORTED,
        "index creation on system columns is not supported",
    )
}

/// Whether every table's rows answer to `name` already.
pub fn is_system_column(name: &str) -> bool {
    SYSTEM_COLUMNS.contains(&name)
}

pub(super) fn too_many_keys() -> SqlError {
    SqlError::new(
        SqlState::TOO_MANY_COLUMNS,
        format!("cannot use more than {MAX_KEYS} columns in an index"),
    )
}

fn constraint(n: &Node) -> Option<&Constraint> {
    match inner(n)? {
        N::Constraint(k) => Some(k),
        _ => None,
    }
}

pub(super) fn create_table(c: &CreateStmt, sql: &str) -> SqlResult<CreateTable> {
    Ok(CreateTable {
        table: table_name(sql, c.relation.as_ref())?,
        if_not_exists: c.if_not_exists,
        stmt: c.clone(),
        sql: sql.to_string(),
    })
}

impl CreateTable {
    /// The schemas in which the types of its columns are looked for, where that is written, and the
    /// error if there is none.
    pub fn type_schemas(&self) -> impl Iterator<Item = (&str, SqlError)> {
        self.stmt.table_elts.iter().filter_map(|e| match inner(e) {
            Some(N::ColumnDef(d)) => type_schema(d.type_name.as_ref(), &self.sql),
            _ => None,
        })
    }

    /// The columns and keys it defines, checked as `transformCreateStmt` and `DefineRelation`
    /// check them.
    pub fn read(&self) -> SqlResult<NewTable<'_>> {
        read(&self.stmt, &self.table.name, &self.sql)
    }
}

fn read<'a>(c: &'a CreateStmt, table: &'a str, sql: &'a str) -> SqlResult<NewTable<'a>> {
    let mut r = Reader::new(sql, table, 0);
    r.columns.reserve(c.table_elts.len());
    for (given, feature) in [
        (!c.inh_relations.is_empty(), "INHERITS"),
        (c.of_typename.is_some(), "CREATE TABLE OF"),
        (!c.tablespacename.is_empty(), "TABLESPACE"),
        (!c.access_method.is_empty(), "USING an access method"),
    ] {
        if given {
            r.refuse(feature);
        }
    }
    let group = storage(&c.options, &mut |feature| r.refuse(feature))?;
    for e in &c.table_elts {
        match inner(e) {
            Some(N::ColumnDef(d)) => r.column(d)?,
            Some(N::Constraint(k)) => {
                r.constraint(k, None, (false, false))?;
            }
            _ => r.refuse("LIKE"),
        }
    }
    let (primary_key, uniques) = r.resolve_keys()?;
    // What DefineRelation checks after the keys.
    if let Some(e) = on_commit(c.oncommit) {
        return Err(e);
    }
    if r.columns.len() > MAX_COLUMNS {
        return Err(SqlError::new(
            SqlState::TOO_MANY_COLUMNS,
            format!("tables can have at most {MAX_COLUMNS} columns"),
        ));
    }
    let mut names = std::collections::BTreeSet::new();
    for c in &r.columns {
        if !names.insert(&*c.name) {
            return Err(SqlError::new(
                SqlState::DUPLICATE_COLUMN,
                format!("column \"{}\" specified more than once", c.name),
            ));
        }
    }
    if let Some(c) = r
        .columns
        .iter()
        .find(|c| SYSTEM_COLUMNS.contains(&&*c.name))
    {
        return Err(SqlError::new(
            SqlState::DUPLICATE_COLUMN,
            format!(
                "column name \"{}\" conflicts with a system column name",
                c.name
            ),
        ));
    }
    if r.columns.is_empty() {
        r.refuse("a table without columns");
    }
    Ok(NewTable {
        columns: r.columns,
        primary_key,
        uniques,
        checks: Vec::new(),
        foreign: r.foreign,
        sequences: r.sequences,
        group,
        refused: r.refused,
        conditions: r.checks,
        table,
        stmt: c,
        sql,
    })
}
