//! `pg_get_ruledef` and `pg_get_functiondef`: what would make a rule or a function anew.

use std::fmt::Write as _;
use std::sync::OnceLock;

use pscale_exec::error::{ExecError, Result, SqlState};
use pscale_exec::func::quote_ident;
use pscale_exec::scalar::Style;
use pscale_exec::types::Datum;
use pscale_sql::Layout;

use super::functions::{Function, function};
use super::views::known;
use super::{Texts, recorded, text};
use crate::files;
use crate::made::views::view_of;
use crate::names::Path;
use crate::objects::{self, PG_CATALOG};
use crate::tsv::{Row, unescape};

/// `prolang` of the functions that cost 1 unless they say otherwise, those in C and built in.
const IN_C: [u32; 2] = [12, 13];

/// What the rule of a view begins with.
const OF_VIEW: &str = "CREATE RULE \"_RETURN\" AS\n    ON SELECT TO ";

/// The name of the row `oid` of a recorded table.
fn name_in(file: &'static str, column: &str, oid: u32) -> Option<String> {
    let (f, mut rows) = files::rows(file);
    let (at, name) = (f.column("oid"), f.column(column));
    let row = rows.find(|r: &Row| r.number(at) == oid)?;
    unescape(row.text(name)).map(Into::into)
}

impl Path {
    /// `make_ruledef`. The rule of a view is its query.
    pub(super) fn rule(&self, oid: u32, pretty: bool, style: &Style) -> Result<Datum> {
        let seen = self.directory.seen();
        let own = seen
            .zip(view_of(oid))
            .and_then(|(s, id)| s.stored_query(id).cloned());
        if let Some(view) = own {
            let schema = self.directory.schema(&view.schema).unwrap_or_default();
            let is_visible = self.directory.relation(&self.schemas(), &view.name) == Some(view.id);
            let mut out = String::from(OF_VIEW);
            self.push_schema(pretty && is_visible, schema, &mut out);
            out.push_str(&quote_ident(&view.name));
            out.push_str(" DO INSTEAD ");
            if let Datum::Text(query) = self.view(view.id, &[Datum::Bool(pretty)], style)? {
                out.push_str(&query);
            }
            return Ok(text(out));
        }
        Ok(self.system_rule(oid, pretty).map_or(Datum::Null, text))
    }

    fn system_rule(&self, oid: u32, pretty: bool) -> Option<String> {
        static PLAIN: OnceLock<Texts> = OnceLock::new();
        static PRETTY: OnceLock<Texts> = OnceLock::new();
        let other = match pretty {
            true => recorded(("rules", "pretty"), &PRETTY, oid),
            false => recorded(("rules", "definition"), &PLAIN, oid),
        };
        if let Some(rule) = other {
            return Some(rule.to_string());
        }
        let (f, mut rows) = files::rows("pg_rewrite");
        let [at, class] = ["oid", "ev_class"].map(|c| f.column(c));
        let view = rows.find(|r| r.number(at) == oid)?.number(class);
        let relations = objects::relations();
        let of = relations.get(view)?;
        let mut out = String::from(OF_VIEW);
        self.push_schema(
            pretty && self.is_visible(relations, of, false),
            of.schema,
            &mut out,
        );
        out.push_str(&quote_ident(of.name));
        out.push_str(" DO INSTEAD ");
        let layout = Layout {
            pretty,
            width: Some(0),
        };
        out.push_str(known(view, layout)?);
        Some(out)
    }

    /// `pg_get_functiondef`.
    pub(super) fn function_definition(&self, oid: u32) -> Result<Option<String>> {
        let Some(f) = function(oid) else {
            return Ok(None);
        };
        let name = f.name();
        if f.text("prokind") == "a" {
            let e = format!("\"{name}\" is an aggregate function");
            return Err(ExecError::new(SqlState::Source("42809"), e));
        }
        if !f.is_null("prosqlbody") {
            let e = "pg_get_functiondef of a function with a body in SQL";
            return Err(ExecError::unsupported(e));
        }
        Ok(self.defined(&f, &name))
    }

    fn defined(&self, f: &Function, name: &str) -> Option<String> {
        let is_procedure = f.text("prokind") == "p";
        let what = if is_procedure {
            "PROCEDURE"
        } else {
            "FUNCTION"
        };
        let mut out = format!("CREATE OR REPLACE {what} ");
        self.push_schema(false, f.number("pronamespace"), &mut out);
        let arguments = self.function_arguments(f.oid, true)?;
        writeln!(out, "{}({arguments})", quote_ident(name)).ok()?;
        if let Some(result) = self.function_result(f.oid) {
            writeln!(out, " RETURNS {result}").ok()?;
        }
        let language = name_in("pg_language", "lanname", f.number("prolang"))?;
        writeln!(out, " LANGUAGE {}", quote_ident(&language)).ok()?;
        let mut marks = String::new();
        let mut mark = |is: bool, word: &str| marks.push_str(if is { word } else { "" });
        mark(f.text("prokind") == "w", " WINDOW");
        mark(f.text("provolatile") == "i", " IMMUTABLE");
        mark(f.text("provolatile") == "s", " STABLE");
        mark(f.text("proparallel") == "s", " PARALLEL SAFE");
        mark(f.text("proparallel") == "r", " PARALLEL RESTRICTED");
        mark(f.text("proisstrict") == "true", " STRICT");
        mark(f.text("prosecdef") == "true", " SECURITY DEFINER");
        mark(f.text("proleakproof") == "true", " LEAKPROOF");
        let usual = if IN_C.contains(&f.number("prolang")) {
            "1"
        } else {
            "100"
        };
        if f.text("procost") != usual {
            write!(marks, " COST {}", f.text("procost")).ok()?;
        }
        if !matches!(f.text("prorows"), "0" | "1000") {
            write!(marks, " ROWS {}", f.text("prorows")).ok()?;
        }
        if let Some(support) = function(f.number("prosupport")) {
            marks.push_str(" SUPPORT ");
            let functions = objects::functions();
            let is_visible = functions.get(support.oid);
            let is_visible = is_visible.is_some_and(|o| self.is_visible(functions, o, true));
            self.push_schema(is_visible, PG_CATALOG, &mut marks);
            marks.push_str(&quote_ident(&support.name()));
        }
        if !marks.is_empty() {
            marks.push('\n');
        }
        out.push_str(&marks);
        out.push_str("AS ");
        if !f.is_null("probin") {
            write!(out, "'{}', ", unescape(f.text("probin"))?).ok()?;
        }
        let source = unescape(f.text("prosrc"))?;
        let mut quote = format!("${}", what.to_lowercase());
        while source.contains(&quote) {
            quote.push('x');
        }
        writeln!(out, "{quote}${source}{quote}$").ok()?;
        Some(out)
    }
}
