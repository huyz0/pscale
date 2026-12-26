//! `EXPLAIN` (`ExplainQuery` in `explain.c`).

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{DefElem, ExplainStmt, Token};

use super::copy::Part;
use super::copy::options::{flag, text as text_value};
use super::cursor::{Execute, after, before, execute, piece};
use super::filled;
use crate::bind::{has_into, inner};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::explain::{Format, Options};
use crate::ffi;

/// `EXPLAIN`.
#[derive(Clone, Debug, PartialEq)]
pub struct Explain {
    /// What it is to show.
    pub options: Options,
    /// What it explains.
    pub what: Explained,
}

/// What an `EXPLAIN` explains.
#[derive(Clone, Debug, PartialEq)]
pub enum Explained {
    /// A query or a write.
    Query(Part),
    /// What a prepared statement runs.
    Execute(Box<Execute>),
}

/// The statement in `text`, which begins with `EXPLAIN` and its options.
fn explained(text: &str, before: usize, options: bool) -> SqlResult<Part> {
    let mut tokens = ffi::scan(text, true).unwrap_or_default();
    let comments = [Token::SqlComment as i32, Token::CComment as i32];
    tokens.retain(|t| !comments.contains(&t.token));
    let is = |i: usize, t: Token| tokens.get(i).is_some_and(|k| k.token == t as i32);
    let mut at = 1;
    if options && is(at, Token::Ascii40) {
        let mut depth = 0;
        while at < tokens.len() {
            depth += i32::from(is(at, Token::Ascii40)) - i32::from(is(at, Token::Ascii41));
            at += 1;
            if depth == 0 {
                break;
            }
        }
    } else {
        while [Token::Analyze, Token::Analyse, Token::Verbose]
            .iter()
            .any(|t| is(at, *t))
        {
            at += 1;
        }
    }
    let from = tokens.get(at).map_or(text.len(), |t| t.start as usize);
    Ok(piece(text, before, from, text.len()))
}

/// `EXPLAIN`, the statement `text` of the query `sql`.
pub(super) fn explain(sql: &str, text: &str, e: &ExplainStmt) -> SqlResult<Explain> {
    let options = options(sql, e)?;
    let part = explained(text, before(sql, text), !e.options.is_empty())?;
    let what = match e.query.as_deref().and_then(inner) {
        Some(N::ExecuteStmt(e)) => {
            let from = text.len() - part.text.len();
            Explained::Execute(Box::new(execute(sql, &text[from..], e)?))
        }
        Some(N::DeclareCursorStmt(_)) => {
            Explained::Query(after(&part.text, part.before as usize, Token::For)?)
        }
        Some(N::SelectStmt(s)) if has_into(s) => {
            // It would make the table.
            if options.analyze {
                return Err(SqlError::unsupported("EXPLAIN of this statement"));
            }
            let from = text.len() - part.text.len();
            Explained::Query(Part {
                text: filled::without_into(sql, &text[from..], s)?.0,
                ..part
            })
        }
        Some(
            N::SelectStmt(_)
            | N::InsertStmt(_)
            | N::UpdateStmt(_)
            | N::DeleteStmt(_)
            | N::MergeStmt(_),
        ) => Explained::Query(part),
        Some(N::CreateTableAsStmt(c))
            if !options.analyze
                && matches!(c.query.as_deref().and_then(inner), Some(N::SelectStmt(_))) =>
        {
            let mut query = after(&part.text, part.before as usize, Token::As)?;
            filled::cut_data(&mut query.text);
            Explained::Query(query)
        }
        _ => return Err(SqlError::unsupported("EXPLAIN of this statement")),
    };
    Ok(Explain { options, what })
}

fn options(sql: &str, e: &ExplainStmt) -> SqlResult<Options> {
    let mut o = Options::default();
    let (mut timing, mut summary) = (None, None);
    let mut asks = Vec::new();
    for d in &e.options {
        let Some(N::DefElem(d)) = inner(d) else {
            continue;
        };
        let at = |code, e: String| SqlError::at(code, e, sql, d.location);
        let invalid = |d: &DefElem, value: &str| {
            let e = format!(
                "unrecognized value for EXPLAIN option \"{}\": \"{value}\"",
                d.defname
            );
            at(SqlState::INVALID_PARAMETER_VALUE, e)
        };
        match &*d.defname {
            "analyze" => o.analyze = flag(d)?,
            "verbose" => o.verbose = flag(d)?,
            "costs" => o.costs = flag(d)?,
            "settings" => o.settings = flag(d)?,
            "generic_plan" => o.generic = flag(d)?,
            "timing" => timing = Some(flag(d)?),
            "summary" => summary = Some(flag(d)?),
            // Nothing is counted: there are no shared buffers, and a write's log is its transaction's.
            "buffers" => drop(flag(d)?),
            "wal" => asks.push(("WAL", flag(d)?, false)),
            "memory" => asks.push(("MEMORY", flag(d)?, true)),
            "serialize" => {
                let given = d.arg.is_some().then(|| text_value(d)).transpose()?;
                let on = match given.as_deref() {
                    None | Some("text" | "binary") => true,
                    Some("off" | "none") => false,
                    Some(v) => return Err(invalid(d, v)),
                };
                asks.push(("SERIALIZE", on, true));
            }
            "format" => {
                o.format = match &*text_value(d)? {
                    "text" => Format::Text,
                    "xml" => Format::Xml,
                    "json" => Format::Json,
                    "yaml" => Format::Yaml,
                    v => return Err(invalid(d, v)),
                };
            }
            name => {
                let e = format!("unrecognized EXPLAIN option \"{name}\"");
                return Err(at(SqlState::SYNTAX_ERROR, e));
            }
        }
    }
    let invalid = |e: String| Err(SqlError::new(SqlState::INVALID_PARAMETER_VALUE, e));
    let on = |name: &str| asks.iter().rev().find(|a| a.0 == name).is_some_and(|a| a.1);
    for (name, on) in [
        ("WAL", on("WAL")),
        ("TIMING", timing == Some(true)),
        ("SERIALIZE", on("SERIALIZE")),
    ] {
        if on && !o.analyze {
            return invalid(format!("EXPLAIN option {name} requires ANALYZE"));
        }
    }
    if o.generic && o.analyze {
        let e = "EXPLAIN options ANALYZE and GENERIC_PLAN cannot be used together";
        return invalid(e.into());
    }
    if let Some((name, ..)) = asks.iter().find(|a| a.2 && on(a.0)) {
        return Err(SqlError::unsupported(&format!("EXPLAIN option {name}")));
    }
    o.timing = timing.unwrap_or(o.analyze);
    o.summary = summary.unwrap_or(o.analyze);
    Ok(o)
}
