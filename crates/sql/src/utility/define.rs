//! `CREATE TABLE` (`parse_utilcmd.c`).

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{
    ColumnDef as PgColumn, ConstrType, Constraint, CreateStmt, Node, RangeVar, TypeName, a_const,
};
use pscale_exec::scalar::Style;
use pscale_exec::scalar::eval::Env;
use pscale_exec::types::TypeKind;

use super::default::default_text;
use super::syntax;
use crate::bind::{inner, string};
use crate::catalog::ColumnDef;
use crate::error::{SqlError, SqlResult, SqlState, char_position};
use crate::types::{self, SqlType};

/// Postgres's `INDEX_MAX_KEYS`.
pub(super) const MAX_KEYS: usize = 32;
/// Postgres's `MaxHeapAttributeNumber`.
const MAX_COLUMNS: usize = 1600;
/// The names every table's rows already answer to (`SysAtt`).
const SYSTEM_COLUMNS: [&str; 6] = ["tableoid", "cmax", "xmax", "cmin", "xmin", "ctid"];

/// A relation's name as a command wrote it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableName {
    /// Its schema, if written.
    pub schema: Option<String>,
    /// Its name.
    pub name: String,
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
    /// The first feature not supported.
    refused: Option<SqlError>,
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
        position: char_position(sql, r.location),
    })
}

/// What a `CREATE TABLE` collects while its elements are read.
struct Reader<'a> {
    sql: &'a str,
    table: &'a str,
    columns: Vec<ColumnDef>,
    /// Key constraints in the order written, with whether each is the primary key.
    keys: Vec<(bool, &'a Constraint, Vec<String>)>,
    /// The first feature not supported: refused only if nothing else is wrong.
    refused: Option<SqlError>,
}

impl<'a> Reader<'a> {
    fn refuse(&mut self, feature: &str) {
        self.refused
            .get_or_insert_with(|| SqlError::unsupported(feature));
    }

    fn column(&mut self, d: &'a PgColumn) -> SqlResult<()> {
        if d.coll_clause.is_some() {
            self.refuse("COLLATE");
        }
        if !d.storage_name.is_empty() || !d.compression.is_empty() {
            self.refuse("column STORAGE and COMPRESSION");
        }
        let (table, name) = (self.table, &d.colname);
        let type_name = d.type_name.as_ref();
        let ty = column_type(type_name, self.sql)?;
        if ty.is_some_and(|t| t.oid == types::VOID) {
            let e = format!("column \"{name}\" has pseudo-type void");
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
            default: None,
            stats: None,
        };
        let mut nullable = false;
        for k in d.constraints.iter().filter_map(constraint) {
            let at = k.location;
            match ConstrType::try_from(k.contype) {
                Ok(t @ (ConstrType::ConstrNull | ConstrType::ConstrNotnull)) => {
                    let is_null = t == ConstrType::ConstrNull;
                    if (is_null && col.not_null) || (!is_null && nullable) {
                        return Err(syntax(
                            format!(
                                "conflicting NULL/NOT NULL declarations for column \"{name}\" of table \"{table}\""
                            ),
                            self.sql,
                            at,
                        ));
                    }
                    nullable |= is_null;
                    col.not_null |= !is_null;
                }
                Ok(ConstrType::ConstrDefault) => {
                    if col.default.is_some() {
                        return Err(syntax(
                            format!(
                                "multiple default values specified for column \"{name}\" of table \"{table}\""
                            ),
                            self.sql,
                            at,
                        ));
                    }
                    col.default = Some(String::new());
                }
                _ => self.constraint(k, vec![name.clone()]),
            }
        }
        self.columns.push(col);
        Ok(())
    }

    /// A key, or a constraint that is refused; `keys` are its columns' names.
    fn constraint(&mut self, k: &'a Constraint, keys: Vec<String>) {
        let feature = match ConstrType::try_from(k.contype) {
            Ok(t @ (ConstrType::ConstrPrimary | ConstrType::ConstrUnique)) => {
                self.keys.push((t == ConstrType::ConstrPrimary, k, keys));
                if k.deferrable || k.initdeferred {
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
                    return;
                }
            }
            Ok(ConstrType::ConstrCheck) => "CHECK",
            Ok(ConstrType::ConstrForeign) => "FOREIGN KEY",
            Ok(ConstrType::ConstrExclusion) => "EXCLUDE",
            Ok(ConstrType::ConstrGenerated) => "a generated column",
            Ok(ConstrType::ConstrIdentity) => "an identity column",
            // NOT DEFERRABLE and INITIALLY IMMEDIATE are what a constraint is anyway.
            Ok(ConstrType::ConstrAttrNotDeferrable | ConstrType::ConstrAttrImmediate) => return,
            _ => "a deferrable constraint",
        };
        self.refuse(feature);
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

/// `typenameType`: the type a column names, `None` for one Postgres knows and pscale does not
/// store.
pub(super) fn column_type(t: Option<&TypeName>, sql: &str) -> SqlResult<Option<SqlType>> {
    let t = t.ok_or_else(|| SqlError::unsupported("a column without a type"))?;
    let names: Vec<&str> = t.names.iter().filter_map(string).collect();
    let (name, schema) = match names.as_slice() {
        [n] => (*n, None),
        [s, n] => (*n, Some(*s)),
        _ => return Err(SqlError::unsupported("this type name")),
    };
    if schema.is_none()
        && matches!(
            name,
            "smallserial" | "serial2" | "serial" | "serial4" | "bigserial" | "serial8"
        )
    {
        if !t.array_bounds.is_empty() {
            let message = "array of serial is not implemented";
            return Err(SqlError::at(
                SqlState::FEATURE_NOT_SUPPORTED,
                message,
                sql,
                t.location,
            ));
        }
        return Ok(None);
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
    let stored = TypeKind::of_oid(ty.oid).is_some_and(TypeKind::is_executed);
    Ok((stored && !t.setof && !t.pct_type).then_some(ty))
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
    /// The columns and keys it defines, checked as `transformCreateStmt` and `DefineRelation`
    /// check them.
    pub fn read(&self) -> SqlResult<NewTable<'_>> {
        read(&self.stmt, &self.table.name, &self.sql)
    }
}

impl NewTable<'_> {
    /// Gives the columns their defaults, read under the creating session's `DateStyle` and
    /// time, in microseconds since 2000-01-01: `AddRelationNewConstraints`, after the name is known to be free. A feature that is
    /// not supported is refused here, once nothing else is wrong.
    pub fn settle(&mut self, style: &Style, now: Option<i64>) -> SqlResult<()> {
        let env = &Env {
            style,
            now,
            ..Env::default()
        };
        let columns = self.stmt.table_elts.iter().filter_map(|e| match inner(e) {
            Some(N::ColumnDef(d)) => Some(d),
            _ => None,
        });
        for (d, col) in columns.zip(&mut self.columns) {
            let given = d.constraints.iter().filter_map(constraint);
            let Some(e) = { given }
                .filter(|k| k.contype == ConstrType::ConstrDefault as i32)
                .find_map(|k| k.raw_expr.as_deref())
            else {
                continue;
            };
            match default_text(self.sql, e, col, env) {
                Ok(text) => col.default = Some(text),
                Err(e) if e.code == SqlState::FEATURE_NOT_SUPPORTED && e.position.is_none() => {
                    self.refused.get_or_insert(e);
                }
                Err(e) => return Err(e),
            }
        }
        self.refused.take().map_or(Ok(()), Err)
    }
}

fn read<'a>(c: &'a CreateStmt, table: &'a str, sql: &'a str) -> SqlResult<NewTable<'a>> {
    let mut r = Reader {
        sql,
        table,
        columns: Vec::with_capacity(c.table_elts.len()),
        keys: Vec::new(),
        refused: None,
    };
    for (given, feature) in [
        (!c.inh_relations.is_empty(), "INHERITS"),
        (c.partbound.is_some() || c.partspec.is_some(), "PARTITION"),
        (c.of_typename.is_some(), "CREATE TABLE OF"),
        (!c.tablespacename.is_empty(), "TABLESPACE"),
        (!c.access_method.is_empty(), "USING an access method"),
    ] {
        if given {
            r.refuse(feature);
        }
    }
    // fillfactor leaves room in a Postgres page: pgbench writes it, and here it means nothing.
    let fillfactor = |n: &Node| matches!(inner(n), Some(N::DefElem(d)) if d.defname == "fillfactor" && d.defnamespace.is_empty());
    if !c.options.iter().all(fillfactor) {
        r.refuse("this storage parameter");
    }
    for e in &c.table_elts {
        match inner(e) {
            Some(N::ColumnDef(d)) => r.column(d)?,
            Some(N::Constraint(k)) => {
                let keys = k.keys.iter().filter_map(string).map(str::to_string);
                r.constraint(k, keys.collect());
            }
            _ => r.refuse("LIKE"),
        }
    }
    let (primary_key, uniques) = r.resolve_keys()?;
    // What DefineRelation checks after the keys.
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
        refused: r.refused,
        stmt: c,
        sql,
    })
}
