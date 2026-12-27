//! Tables that a query fills: `CREATE MATERIALIZED VIEW`, `CREATE TABLE AS`, `SELECT INTO` and `REFRESH
//! MATERIALIZED VIEW` (`createas.c`, `matview.c`).

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{
    CreateTableAsStmt, IntoClause, ObjectType, RefreshMatViewStmt, SelectStmt, Token,
};
use pscale_exec::scalar::eval::Env;

use super::copy::Part;
use super::cursor::after;
use super::define::{TableName, on_commit, table_name};
use super::storage::{Lies, storage};
use super::view::{Begins, code, fixed, query_text, without};
use crate::bind::{NewQuery, Settings, inner, stored_query, string, take_into};
use crate::catalog::Catalog;
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ffi;
use crate::types::SqlType;

/// `CREATE MATERIALIZED VIEW`, `CREATE TABLE AS` or `SELECT INTO`.
#[derive(Clone, Debug, PartialEq)]
pub struct CreateAs {
    /// Its name.
    pub name: TableName,
    /// Whether it is a materialized view, and not a table that forgets its query.
    pub materialized: bool,
    /// `IF NOT EXISTS`.
    pub if_not_exists: bool,
    /// Whether it has the query's rows from the start: not `WITH NO DATA`.
    pub fills: bool,
    /// Where its rows are to lie, if that is said.
    pub lies: Option<Lies>,
    /// The names given to its first columns.
    columns: Vec<String>,
    /// The statement; a `SELECT INTO` without its `INTO`.
    statement: Part,
    /// Where the query is in it.
    begins: Begins,
    /// Why there is no such table, which is told after what is wrong with its query.
    refused: Option<SqlError>,
    /// The error of its `ON COMMIT`.
    on_commit: Option<SqlError>,
}

/// `REFRESH MATERIALIZED VIEW`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refresh {
    /// Its name.
    pub name: TableName,
    /// `CONCURRENTLY`.
    pub concurrently: bool,
    /// Whether it gets the query's rows: not `WITH NO DATA`.
    pub fills: bool,
}

/// The query that a new table is filled by.
#[derive(Clone, Debug, PartialEq)]
pub struct FilledBy {
    /// It as text.
    pub text: String,
    /// What that has, under the names of the table's columns.
    pub query: NewQuery,
    /// More names were given than it has columns, or an `ON COMMIT`, which is told once the table's own name
    /// is free.
    pub refused: Option<SqlError>,
}

/// What an `INTO` says: the name, the columns' names, where its rows lie and what is refused of it.
type Target = (TableName, Vec<String>, Option<Lies>, Option<SqlError>);

fn target(sql: &str, into: &IntoClause, materialized: bool) -> SqlResult<Target> {
    let mut refused = None;
    let mut refuse = |feature: &str| {
        refused.get_or_insert(SqlError::unsupported(feature));
    };
    let mut rel = into.rel.clone();
    if let Some(rel) = &mut rel {
        match (&*rel.relpersistence, materialized) {
            ("t", _) => refuse("a temporary table"),
            ("u", false) => refuse("an unlogged table"),
            _ => {}
        }
    }
    if !into.table_space_name.is_empty() {
        refuse("TABLESPACE");
    }
    if !into.access_method.is_empty() {
        refuse("USING an access method");
    }
    let lies = storage(&into.options, &mut refuse)?;
    if let Some(rel) = &mut rel {
        if materialized && rel.relpersistence == "u" {
            let e = "materialized views cannot be unlogged";
            refused = Some(SqlError::new(SqlState::FEATURE_NOT_SUPPORTED, e));
        }
        "p".clone_into(&mut rel.relpersistence);
    }
    let columns = into.col_names.iter().filter_map(string).map(Into::into);
    // Its errors do not say where it stands.
    let name = TableName {
        position: None,
        ..table_name(sql, rel.as_ref())?
    };
    Ok((name, columns.collect(), lies, refused))
}

fn part(sql: &str, text: &str, now: String) -> Part {
    let at = text.as_ptr() as usize - sql.as_ptr() as usize;
    Part {
        text: now,
        before: sql[..at].chars().count() as u32,
    }
}

/// `CREATE MATERIALIZED VIEW` or `CREATE TABLE AS`, the statement `text` of the query `sql`.
pub(super) fn create(sql: &str, text: &str, c: &CreateTableAsStmt) -> SqlResult<CreateAs> {
    let into = c.into.as_deref();
    let into = into.ok_or_else(|| SqlError::internal("a query that fills no table"))?;
    let materialized = c.objtype == ObjectType::ObjectMatview as i32;
    let (name, columns, lies, refused) = target(sql, into, materialized)?;
    if !matches!(c.query.as_deref().and_then(inner), Some(N::SelectStmt(_))) {
        return Err(SqlError::unsupported("CREATE TABLE AS EXECUTE"));
    }
    Ok(CreateAs {
        name,
        materialized,
        if_not_exists: c.if_not_exists,
        fills: !into.skip_data,
        lies,
        columns,
        statement: part(sql, text, text.to_string()),
        begins: Begins::BehindAs,
        refused,
        on_commit: on_commit(into.on_commit),
    })
}

/// `SELECT INTO`, likewise.
pub(super) fn select_into(sql: &str, text: &str, s: &SelectStmt) -> SqlResult<CreateAs> {
    let (without, into) = without_into(sql, text, s)?;
    let (name, columns, lies, refused) = target(sql, &into, false)?;
    Ok(CreateAs {
        name,
        materialized: false,
        if_not_exists: false,
        fills: true,
        lies,
        columns,
        statement: part(sql, text, without),
        begins: Begins::AtOnce,
        refused,
        on_commit: on_commit(into.on_commit),
    })
}

/// The `INTO` of `s`, the statement `text` of the query `sql`, and that text with blanks in its place: the
/// characters behind it stay where they are.
pub(super) fn without_into(
    sql: &str,
    text: &str,
    s: &SelectStmt,
) -> SqlResult<(String, Box<IntoClause>)> {
    let lost = || SqlError::internal("a SELECT INTO without its INTO");
    let into = take_into(&mut s.clone()).ok_or_else(lost)?;
    let start = text.as_ptr() as usize - sql.as_ptr() as usize;
    let name = into.rel.as_ref().map_or(0, |r| r.location);
    let name = usize::try_from(name).unwrap_or(0).saturating_sub(start);
    let tokens = ffi::scan(text, true).ok_or_else(lost)?;
    let from = { tokens.iter() }
        .take_while(|t| (t.start as usize) < name)
        .filter(|t| t.token == Token::Into as i32)
        .last()
        .ok_or_else(lost)?;
    // A name, and more behind points.
    let mut named = tokens.iter().skip_while(|t| (t.start as usize) < name);
    let mut last = named.next().ok_or_else(lost)?;
    while let Some(point) = named.next()
        && point.token == Token::Ascii46 as i32
    {
        last = named.next().ok_or_else(lost)?;
    }
    let (from, to) = (from.start as usize, last.end as usize);
    let cut = text.get(from..to).ok_or_else(lost)?;
    let blank: String = cut.chars().map(|_| ' ').collect();
    Ok(([&text[..from], &blank, &text[to..]].concat(), into))
}

/// `REFRESH MATERIALIZED VIEW`.
pub(super) fn refresh(sql: &str, r: &RefreshMatViewStmt) -> SqlResult<Refresh> {
    Ok(Refresh {
        name: table_name(sql, r.relation.as_ref())?,
        concurrently: r.concurrent,
        fills: !r.skip_data,
    })
}

impl CreateAs {
    /// The tag that it is answered with, but for a number of rows.
    pub fn tag(&self) -> &'static str {
        match (self.materialized, self.begins) {
            (true, _) => "CREATE MATERIALIZED VIEW",
            (_, Begins::BehindAs) => "CREATE TABLE AS",
            _ => "SELECT INTO",
        }
    }

    /// Its query, for which a client may have parameters.
    pub fn query(&self) -> SqlResult<Part> {
        let Part { text, before } = &self.statement;
        if self.begins == Begins::AtOnce {
            return Ok(self.statement.clone());
        }
        let mut query = after(text, *before as usize, Token::As)?;
        cut_data(&mut query.text);
        Ok(query)
    }

    /// Reads its query, whose names `catalog` and `settings` tell of and whose parameters are of the types
    /// `params`, and its literals by `env`.
    pub fn read(
        &self,
        catalog: &dyn Catalog,
        settings: &Settings,
        params: &[SqlType],
        env: &Env<'_>,
    ) -> SqlResult<FilledBy> {
        let text = &*self.statement.text;
        let moved = |mut e: SqlError| {
            e.position = e.position.map(|p| p + self.statement.before);
            e
        };
        let strings = settings.standard_conforming_strings;
        let raw = crate::parse::parse(text, strings).map_err(moved)?;
        let node = raw.first().and_then(|r| r.stmt.as_deref()).and_then(inner);
        let select = match node {
            Some(N::CreateTableAsStmt(c)) => c.query.as_deref().and_then(inner),
            other => other,
        };
        let Some(N::SelectStmt(select)) = select else {
            return Err(SqlError::internal("a table that no query fills"));
        };
        if let Some(into) = take_into(&mut select.clone()) {
            let e = "SELECT ... INTO is not allowed here";
            let mut e = SqlError::new(SqlState::SYNTAX_ERROR, e);
            let at = into.rel.and_then(|r| usize::try_from(r.location).ok());
            let before = at.and_then(|at| text.get(..at));
            e.position = before.map(|b| b.chars().count() as u32 + 1);
            return Err(moved(e));
        }
        let writing = || match self.materialized {
            true => {
                let e = "materialized views must not use data-modifying statements in WITH";
                SqlError::new(SqlState::FEATURE_NOT_SUPPORTED, e)
            }
            false => SqlError::unsupported("CREATE TABLE AS of a WITH that writes"),
        };
        let bound = stored_query(catalog, settings, text, (select, params), writing);
        let (mut query, literals) = bound.map_err(moved)?;
        let fixed = fixed(text, &literals, env).map_err(moved)?;
        if let Some(e) = &self.refused {
            return Err(e.clone());
        }
        for (c, name) in query.columns.iter_mut().zip(&self.columns) {
            c.name = name.as_str().into();
        }
        let too_many = self.columns.len() > query.columns.len();
        let too_many = too_many.then(|| {
            let e = "too many column names were specified";
            SqlError::new(SqlState::SYNTAX_ERROR, e)
        });
        Ok(FilledBy {
            text: query_text(text, strings, &fixed, self.begins, &DATA)?.0,
            query,
            refused: too_many.or_else(|| self.on_commit.clone()),
        })
    }
}

/// Takes what may stand behind the query from `text`, which begins with that.
pub(super) fn cut_data(text: &mut String) {
    let tokens = code(text, true).unwrap_or_default();
    let query = without(&tokens, &DATA);
    if query.len() < tokens.len() {
        text.truncate(query.last().map_or(0, |t| t.end as usize));
    }
}

/// What may stand behind the query.
const DATA: [&[Token]; 2] = [
    &[Token::With, Token::DataP],
    &[Token::With, Token::No, Token::DataP],
];
