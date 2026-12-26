//! `CREATE VIEW`.

use std::collections::BTreeMap;

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{DefElem, Node, ScanToken, Token, ViewCheckOption, ViewStmt};
use pscale_exec::func::quote_ident;
use pscale_exec::scalar::Style;
use pscale_exec::scalar::eval::Env;
use pscale_exec::scalar::ops::to_text;
use pscale_exec::scalar::text::parse_bool;

use super::copy::Part;
use super::define::{TableName, table_name};
use crate::bind::{NewQuery, Settings, has_into, inner, new_not_updatable, stored_query, string};
use crate::catalog::{Catalog, CheckOption, ViewOptions};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ffi;
use crate::ir::Value;
use crate::plan::Slot;
use crate::types::{REGCLASS, element_type, is_time};

/// `CREATE [OR REPLACE] VIEW`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreateView {
    /// Its name.
    pub name: TableName,
    /// `OR REPLACE`.
    pub or_replace: bool,
    /// The names given to its first columns.
    columns: Vec<String>,
    /// The statement.
    statement: Part,
    /// Why there is no such view, which is told after what is wrong with its query.
    refused: Option<SqlError>,
}

/// A view to make.
#[derive(Clone, Debug, PartialEq)]
pub struct NewView {
    /// Its query as text.
    pub text: String,
    /// What that has.
    pub query: NewQuery,
    /// Its options.
    pub options: ViewOptions,
}

fn invalid(message: String) -> SqlError {
    SqlError::new(SqlState::INVALID_PARAMETER_VALUE, message)
}

/// Why no view is made of `v`, whatever its query names (`DefineView`).
fn refused(v: &ViewStmt) -> Option<SqlError> {
    let of = v.view.as_ref()?;
    match &*of.relpersistence {
        "t" => return Some(SqlError::unsupported("a temporary view")),
        "u" => {
            let e = "views cannot be unlogged because they do not have storage";
            return Some(SqlError::new(SqlState::SYNTAX_ERROR, e));
        }
        _ => {}
    }
    None
}

pub(super) fn create(sql: &str, text: &str, v: &ViewStmt) -> SqlResult<CreateView> {
    let mut of = v.view.clone();
    if let Some(of) = &mut of {
        "p".clone_into(&mut of.relpersistence);
    }
    let at = text.as_ptr() as usize - sql.as_ptr() as usize;
    Ok(CreateView {
        name: table_name(sql, of.as_ref())?,
        or_replace: v.replace,
        columns: v
            .aliases
            .iter()
            .filter_map(string)
            .map(Into::into)
            .collect(),
        statement: Part {
            text: text.to_string(),
            before: sql[..at].chars().count() as u32,
        },
        refused: refused(v),
    })
}

impl CreateView {
    /// Reads its query, whose names `catalog` and `settings` tell of, and its literals by `env`.
    pub fn read(
        &self,
        catalog: &dyn Catalog,
        settings: &Settings,
        env: &Env<'_>,
    ) -> SqlResult<NewView> {
        let text = &*self.statement.text;
        let moved = |mut e: SqlError| {
            e.position = e.position.map(|p| p + self.statement.before);
            e
        };
        let strings = settings.standard_conforming_strings;
        let raw = crate::parse::parse(text, strings).map_err(moved)?;
        let raw = raw.first();
        let raw = raw.ok_or_else(|| SqlError::internal("a view without its statement"))?;
        let Some(N::ViewStmt(v)) = raw.stmt.as_deref().and_then(inner) else {
            return Err(SqlError::internal("a view without its statement"));
        };
        if let Some(N::SelectStmt(query)) = v.query.as_deref().and_then(inner)
            && has_into(query)
        {
            // It is not read further.
            let e = "views must not contain SELECT INTO";
            return Err(SqlError::new(SqlState::FEATURE_NOT_SUPPORTED, e));
        }
        let Some(N::SelectStmt(select)) = v.query.as_deref().and_then(inner) else {
            return Err(SqlError::internal("a view of no query"));
        };
        let writing = || {
            let e = "views must not contain data-modifying statements in WITH";
            SqlError::new(SqlState::FEATURE_NOT_SUPPORTED, e)
        };
        let bound = stored_query(catalog, settings, text, (select, &[]), writing);
        let (mut query, literals) = bound.map_err(moved)?;
        let fixed = fixed(text, &literals, env).map_err(moved)?;
        if let Some(e) = &self.refused {
            return Err(e.clone());
        }
        let mut options = options(&v.options)?;
        let check = match v.with_check_option() {
            ViewCheckOption::LocalCheckOption => Some(CheckOption::Local),
            ViewCheckOption::CascadedCheckOption => Some(CheckOption::Cascaded),
            _ => None,
        };
        if check.is_some() {
            once("check_option", options.check)?;
            options.check = check;
        }
        if options.check.is_some()
            && let Some(N::SelectStmt(query)) = v.query.as_deref().and_then(inner)
            && let Some(why) = new_not_updatable(catalog, settings, text, query).map_err(moved)?
        {
            return Err(SqlError::no_check_option(why));
        }
        if self.columns.len() > query.columns.len() {
            let e = "CREATE VIEW specifies more column names than columns";
            return Err(SqlError::new(SqlState::SYNTAX_ERROR, e));
        }
        for (c, name) in query.columns.iter_mut().zip(&self.columns) {
            c.name = name.as_str().into();
        }
        Ok(NewView {
            text: self.query_text(v, strings, &fixed)?,
            query,
            options,
        })
    }

    /// The text of the query alone, which is read with `standard_conforming_strings`, with the strings
    /// that are `fixed`, by where they start.
    fn query_text(
        &self,
        v: &ViewStmt,
        strings: bool,
        fixed: &BTreeMap<u32, String>,
    ) -> SqlResult<String> {
        let behind: &[&[Token]] = match v.with_check_option() {
            ViewCheckOption::NoCheckOption => &[],
            _ => &CHECK_OPTION,
        };
        let text = &*self.statement.text;
        let (query, recursive) = query_text(text, strings, fixed, Begins::BehindAs, behind)?;
        if !recursive {
            return Ok(query);
        }
        // `makeRecursiveViewSelect`.
        let columns: Vec<String> = self.columns.iter().map(|c| quote_ident(c)).collect();
        let (name, columns) = (quote_ident(&self.name.name), columns.join(", "));
        Ok(format!(
            "WITH RECURSIVE {name} ({columns}) AS ({query}) SELECT {columns} FROM {name}"
        ))
    }
}

/// `WITH [CASCADED | LOCAL] CHECK OPTION`.
const CHECK_OPTION: [&[Token]; 3] = [
    &[Token::With, Token::Check, Token::Option],
    &[Token::With, Token::Cascaded, Token::Check, Token::Option],
    &[Token::With, Token::Local, Token::Check, Token::Option],
];

/// Where a query begins in the statement that has it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Begins {
    /// With it.
    AtOnce,
    /// Behind the first `AS` outside parentheses.
    BehindAs,
}

/// The tokens of `text`, but for comments and what ends it.
pub(super) fn code(text: &str, strings: bool) -> Option<Vec<ScanToken>> {
    let mut tokens = ffi::scan(text, strings)?;
    tokens.retain(|t| ![Token::SqlComment as i32, Token::CComment as i32].contains(&t.token));
    while tokens
        .pop_if(|t| t.token == Token::Ascii59 as i32)
        .is_some()
    {}
    Some(tokens)
}

/// `tokens` without the one of `behind` that they end with, if any.
pub(super) fn without<'a>(tokens: &'a [ScanToken], behind: &[&[Token]]) -> &'a [ScanToken] {
    let mut ends = behind.iter().filter_map(|with| {
        let (query, last) = tokens.split_at(tokens.len().checked_sub(with.len())?);
        let last = last.iter().map(|t| t.token);
        last.eq(with.iter().map(|t| *t as i32)).then_some(query)
    });
    ends.next().unwrap_or(tokens)
}

/// The text of the query that `begins` in `text`, a statement, with the strings that are `fixed`, by where
/// they start; and whether the statement says `RECURSIVE` before it. What stands `behind` the query, one of
/// these, is no part of it. It is read with `standard_conforming_strings`.
pub(super) fn query_text(
    text: &str,
    strings: bool,
    fixed: &BTreeMap<u32, String>,
    begins: Begins,
    behind: &[&[Token]],
) -> SqlResult<(String, bool)> {
    if !strings && text.contains('\\') {
        return Err(SqlError::unsupported(
            "a backslash in a stored query without standard_conforming_strings",
        ));
    }
    let lost = || SqlError::internal("a view without the text of its query");
    let is = |t: Token| move |n: i32| n == t as i32;
    let all = code(text, strings).ok_or_else(lost)?;
    let tokens = without(&all, behind);
    let (mut depth, mut recursive) = (0, false);
    let mut from = (begins == Begins::AtOnce).then_some(0);
    for t in tokens {
        if from.is_some() {
            break;
        }
        match t.token {
            n if is(Token::Ascii40)(n) => depth += 1,
            n if is(Token::Ascii41)(n) => depth -= 1,
            n if is(Token::Recursive)(n) => recursive = true,
            n if depth == 0 && is(Token::As)(n) => from = Some(t.end as usize),
            _ => {}
        }
    }
    let end = tokens.last().map_or(0, |t| t.end as usize);
    let mut from = from.ok_or_else(lost)?;
    let mut query = String::new();
    for (i, t) in tokens.iter().enumerate() {
        let Some(new) = u32::try_from(t.start).ok().and_then(|at| fixed.get(&at)) else {
            continue;
        };
        if tokens
            .get(i + 1)
            .is_some_and(|n| is(Token::Uescape)(n.token))
        {
            return Err(SqlError::unsupported("a date with UESCAPE in a view"));
        }
        query.push_str(text.get(from..t.start as usize).ok_or_else(lost)?);
        query.push_str(new);
        from = t.end as usize;
    }
    query.push_str(text.get(from..end).ok_or_else(lost)?);
    Ok((query.trim().to_string(), recursive))
}

/// What is written for the `literals` of `text` that another session may read otherwise, by where they
/// start: dates and times, in the one form that every `DateStyle` reads alike, and lists of relations, by
/// their numbers. All are read here, as Postgres reads them when it makes the view.
pub(super) fn fixed(
    text: &str,
    literals: &[Slot],
    env: &Env<'_>,
) -> SqlResult<BTreeMap<u32, String>> {
    let mut out: BTreeMap<u32, String> = BTreeMap::new();
    for slot in literals {
        if !matches!(slot.value, Value::Str(_)) || slot.ty.oid == REGCLASS {
            continue;
        }
        let value = slot.read(&slot.value, env, text, slot.loc)?;
        let of = element_type(slot.ty.oid);
        if !is_time(of.unwrap_or(slot.ty.oid)) && of != Some(REGCLASS) {
            continue;
        }
        let mut new = String::new();
        to_text(&value, <&Style>::default(), &mut new);
        let new = format!("'{}'", new.replace('\'', "''"));
        // Read as two types, as in an IN of several, one text cannot stand for both values.
        if out
            .insert(slot.loc, new.clone())
            .is_some_and(|old| old != new)
        {
            return Err(SqlError::unsupported("a date read as two types in a view"));
        }
    }
    Ok(out)
}

/// `view_reloptions`.
pub(super) fn options(all: &[Node]) -> SqlResult<ViewOptions> {
    let mut out = ViewOptions::default();
    for n in all {
        let Some(N::DefElem(d)) = inner(n) else {
            continue;
        };
        if d.defnamespace == "toast" {
            // Those of a table that no view has.
            continue;
        }
        if !d.defnamespace.is_empty() {
            let e = format!("unrecognized parameter namespace \"{}\"", d.defnamespace);
            return Err(invalid(e));
        }
        let name = &*d.defname;
        match name {
            "security_barrier" => {
                once(name, out.barrier)?;
                out.barrier = Some(flag(d)?);
            }
            "security_invoker" => {
                once(name, out.invoker)?;
                out.invoker = Some(flag(d)?);
            }
            "check_option" => {
                once(name, out.check)?;
                let given = written(d);
                let check = CheckOption::named(&given).ok_or_else(|| {
                    let e = format!("invalid value for enum option \"{name}\": {given}");
                    invalid(e).with_detail("Valid values are \"local\" and \"cascaded\".")
                })?;
                out.check = Some(check);
            }
            name => return Err(invalid(format!("unrecognized parameter \"{name}\""))),
        }
    }
    Ok(out)
}

/// The options that a `RESET` names; others are nothing to it.
pub(super) fn reset(all: &[Node]) -> SqlResult<ViewOptions> {
    let mut out = ViewOptions::default();
    for d in all {
        let Some(N::DefElem(d)) = inner(d) else {
            continue;
        };
        if d.arg.is_some() {
            let e = "RESET must not include values for parameters";
            return Err(SqlError::new(SqlState::SYNTAX_ERROR, e));
        }
        match &*d.defname {
            "security_barrier" => out.barrier = Some(false),
            "security_invoker" => out.invoker = Some(false),
            "check_option" => out.check = Some(CheckOption::Local),
            _ => {}
        }
    }
    Ok(out)
}

/// The error of an option `name` that has a value already.
fn once<T>(name: &str, before: Option<T>) -> SqlResult<()> {
    let e = || invalid(format!("parameter \"{name}\" specified more than once"));
    before.map_or(Ok(()), |_| Err(e()))
}

/// The value of an option, `true` if none is written.
fn written(d: &DefElem) -> String {
    let Some(value) = d.arg.as_deref() else {
        return "true".to_string();
    };
    match inner(value) {
        Some(N::Integer(i)) => i.ival.to_string(),
        Some(N::Float(f)) => f.fval.clone(),
        Some(N::TypeName(t)) => t.names.iter().filter_map(string).collect(),
        _ => string(value).unwrap_or_default().to_string(),
    }
}

fn flag(d: &DefElem) -> SqlResult<bool> {
    let shown = written(d);
    parse_bool(&shown).map_err(|_| {
        invalid(format!(
            "invalid value for boolean option \"{}\": {shown}",
            d.defname
        ))
    })
}
