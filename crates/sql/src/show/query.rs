//! The query of a view as Postgres writes it back (`get_query_def`): what `pg_get_viewdef` gives.

use std::sync::Arc;

use pg_query::protobuf::{CteMaterialize, SetOperation};
use pscale_exec::func::quote_ident;
use pscale_exec::scalar::Style;

use super::clause::is_call;
use super::names::Entries;
use super::record::is_whole;
use super::value::literal;
use super::{Kind, Printer};
use crate::bind::drawn::{self, Body, Query, Select, Side, Sublink};
use crate::bind::record::RowType;
use crate::catalog::{Catalog, ViewColumn, ViewDef};
use crate::error::{SqlError, SqlResult};
use crate::ir::{ColId, Expr, Rel, SubqueryKind, Value};

/// How far a clause stands in, and what continues one (`PRETTYINDENT_STD`, `PRETTYINDENT_VAR`).
const STEP: usize = 8;
pub(super) const MORE: usize = 4;

/// How a view is to be written.
#[derive(Clone, Copy, Debug)]
pub struct Layout {
    /// Only with the parentheses that are needed.
    pub pretty: bool,
    /// The length of the lines that select lists and `FROM` are broken into, if they are: with 0 each
    /// entry has a line.
    pub width: Option<usize>,
}

/// What a view's query is written with.
#[derive(Clone, Copy)]
pub(super) struct About<'a> {
    pub catalog: &'a dyn Catalog,
    pub view: &'a ViewDef,
    /// Where the reader looks names up.
    pub path: &'a [String],
    sublinks: &'a [Sublink],
    pub rows: &'a [Arc<RowType>],
    width: Option<usize>,
}

/// A query that is being written: `deparse_namespace` and the parts of `deparse_context` that change
/// with it.
pub(super) struct Level<'a> {
    pub entries: Entries,
    pub select: Option<&'a Select>,
    /// The queries of its `WITH`.
    pub withs: Vec<&'a str>,
    /// Whether columns are written with their table.
    prefix: bool,
    /// The names of the view's columns, if they are this query's.
    pub result: Option<&'a [ViewColumn]>,
    /// Whether somebody reads the names of its columns.
    named: bool,
    pub grouping: bool,
    ordering: bool,
}

/// The query of `view` as `pg_get_viewdef` writes it for one who looks names up in `path`.
pub fn shown_view(
    catalog: &dyn Catalog,
    view: &ViewDef,
    path: &[String],
    style: &Style,
    layout: Layout,
) -> SqlResult<String> {
    let drawn = drawn::draw(catalog, view)?;
    let mut p = Printer::new(&[], style, layout.pretty);
    p.about = Some(About {
        catalog,
        view,
        path,
        sublinks: &drawn.sublinks,
        rows: &drawn.rows,
        width: layout.width,
    });
    p.query(&drawn.query, Some(&view.columns), true)?;
    p.push(";");
    Ok(p.out)
}

/// The column that `e` is: its id, or that of one beside it and its name, if it is one of the system.
fn column_of(e: &Expr) -> Option<(ColId, Option<&'static str>)> {
    match e {
        Expr::Col { id, .. } => Some((*id, None)),
        Expr::Func {
            args,
            form: crate::ir::Form::TableOid,
            ..
        } => Some((column_of(args.first()?)?.0, Some("tableoid"))),
        _ => None,
    }
}

/// The number of the query that `rel` stands for.
fn number(rel: &Rel) -> Option<usize> {
    match rel {
        Rel::Values { cols, .. } => cols.first().map(|c| c.0 as usize),
        Rel::Project { input, .. } | Rel::Aggregate { input, .. } => number(input),
        _ => None,
    }
}

fn lost() -> SqlError {
    SqlError::internal("a part of a view's query is not known")
}

impl<'a> Printer<'a> {
    pub(super) fn about(&self) -> SqlResult<About<'a>> {
        self.about.ok_or_else(lost)
    }

    pub(super) fn level(&mut self) -> SqlResult<&mut Level<'a>> {
        self.levels.last_mut().ok_or_else(lost)
    }

    /// `get_query_def`, where the names of its columns are `result`'s, or its own.
    pub(super) fn query(
        &mut self,
        q: &'a Query,
        result: Option<&'a [ViewColumn]>,
        named: bool,
    ) -> SqlResult<()> {
        let none = &[][..];
        let (select, from) = match &q.body {
            Body::Select(s) => (Some(&**s), &s.from[..]),
            Body::Set(_) => (None, none),
        };
        let taken = { self.levels.iter() }
            .flat_map(|l| l.entries.all.iter().filter_map(|e| e.name.clone()));
        let entries = Entries::new(from, taken);
        let level = Level {
            prefix: !self.levels.is_empty() || entries.all.len() != 1,
            entries,
            select,
            withs: q.with.iter().map(|w| &*w.name).collect(),
            result,
            named,
            grouping: false,
            ordering: false,
        };
        self.levels.push(level);
        let indent = self.indent;
        self.with(q)?;
        match &q.body {
            Body::Select(s) => self.select(s)?,
            Body::Set(side) => self.side(side)?,
        }
        if !q.order.is_empty() {
            self.clause(" ORDER BY ", 1);
            self.order(q)?;
        }
        if let Some(e) = &q.offset {
            self.clause(" OFFSET ", 0);
            self.expr(e, false)?;
        }
        if let Some(e) = &q.limit {
            self.clause(" LIMIT ", 0);
            match literal(e) {
                Some(Value::Null) => self.push("ALL"),
                _ => self.expr(e, false)?,
            }
        }
        self.locks(&q.locks)?;
        self.indent = indent;
        self.levels.pop();
        Ok(())
    }

    /// A clause on a line of its own, `plus` further in.
    pub(super) fn clause(&mut self, word: &str, plus: usize) {
        self.indent = self.indent.saturating_sub(STEP);
        self.line_plus(word, plus);
        self.indent += STEP;
    }

    fn with(&mut self, q: &'a Query) -> SqlResult<()> {
        if q.with.is_empty() {
            return Ok(());
        }
        self.indent += STEP;
        self.push(" ");
        for (i, w) in q.with.iter().enumerate() {
            self.push(match (i, q.recursive) {
                (0, true) => "WITH RECURSIVE ",
                (0, false) => "WITH ",
                _ => ", ",
            });
            self.push(&quote_ident(&w.name));
            self.names(&w.columns);
            self.push(match w.materialized {
                CteMaterialize::Always => " AS MATERIALIZED (",
                CteMaterialize::Never => " AS NOT MATERIALIZED (",
                _ => " AS (",
            });
            self.line("");
            self.query(&w.query, None, true)?;
            self.line("");
            self.push(")");
        }
        self.indent -= STEP;
        self.line("");
        Ok(())
    }

    /// `(a, b)`, or nothing.
    pub(super) fn names(&mut self, names: &[impl AsRef<str>]) {
        if !names.is_empty() {
            let all: Vec<_> = names.iter().map(|n| quote_ident(n.as_ref())).collect();
            self.push(&format!("({})", all.join(", ")));
        }
    }

    /// `get_setop_query`.
    fn side(&mut self, side: &'a Side) -> SqlResult<()> {
        let (op, all, left, right) = match side {
            Side::Query(q) => {
                let parens = !q.with.is_empty()
                    || !q.order.is_empty()
                    || q.offset.is_some()
                    || q.limit.is_some()
                    || !q.locks.is_empty()
                    || matches!(q.body, Body::Set(_));
                self.push(if parens { "(" } else { "" });
                let level = self.level()?;
                let (result, named) = (level.result, level.named);
                self.query(q, result, named)?;
                self.push(if parens { ")" } else { "" });
                return Ok(());
            }
            Side::Both {
                op,
                all,
                left,
                right,
            } => (*op, *all, &**left, &**right),
        };
        let parens = match left {
            Side::Both { op: o, all: a, .. } => (*o, *a) != (op, all),
            Side::Query(_) => false,
        };
        if parens {
            self.push("(");
            self.indent += STEP;
            self.line("");
        }
        self.side(left)?;
        if parens {
            self.indent = self.indent.saturating_sub(STEP);
            self.line(") ");
        } else {
            self.line("");
        }
        self.push(match op {
            SetOperation::SetopIntersect => "INTERSECT ",
            SetOperation::SetopExcept => "EXCEPT ",
            _ => "UNION ",
        });
        self.push(if all { "ALL " } else { "" });
        let parens = matches!(right, Side::Both { .. });
        let step = if parens { STEP } else { 0 };
        self.push(if parens { "(" } else { "" });
        self.indent += step;
        self.line("");
        let named = std::mem::replace(&mut self.level()?.named, false);
        self.side(right)?;
        self.level()?.named = named;
        self.indent = self.indent.saturating_sub(step);
        if parens {
            self.line(")");
        }
        Ok(())
    }

    /// `get_basic_select_query`.
    fn select(&mut self, s: &'a Select) -> SqlResult<()> {
        self.indent += STEP;
        self.push(" ");
        if let Some(rows) = self.only_values(s)? {
            return self.values(rows);
        }
        self.push("SELECT");
        self.distinct(s)?;
        self.targets(s)?;
        self.from(&s.from)?;
        if let Some(e) = &s.filter {
            self.clause(" WHERE ", 1);
            self.expr(e, false)?;
        }
        if !s.groups.is_empty() {
            self.clause(" GROUP BY ", 1);
            self.level()?.grouping = true;
            for (i, g) in s.groups.iter().enumerate() {
                self.push(if i > 0 { ", " } else { "" });
                self.key(&s.targets[*g].expr)?;
            }
            self.level()?.grouping = false;
        }
        if let Some(e) = &s.having {
            self.clause(" HAVING ", 0);
            self.expr(e, false)?;
        }
        self.windows(s)
    }

    /// What `f` writes, apart.
    pub(super) fn apart(
        &mut self,
        f: impl FnOnce(&mut Self) -> SqlResult<()>,
    ) -> SqlResult<String> {
        let out = std::mem::take(&mut self.out);
        let written = f(self);
        let new = std::mem::replace(&mut self.out, out);
        written.map(|()| new)
    }

    /// Adds `new`, on a line of its own if it is `not_first` and the last one would get too long or
    /// `anyway`.
    pub(super) fn wrapped(&mut self, new: &str, not_first: bool, anyway: bool) -> SqlResult<()> {
        if let Some(width) = self.about()?.width {
            if new.starts_with('\n') {
                self.out.truncate(self.out.trim_end_matches(' ').len());
            } else if not_first {
                let line = self.out.rfind('\n').map_or(0, |at| at + 1);
                if anyway || self.out.len() - line + new.len() > width {
                    self.clause("", MORE);
                }
            }
        }
        self.push(new);
        Ok(())
    }

    /// `get_target_list`.
    fn targets(&mut self, s: &'a Select) -> SqlResult<()> {
        let mut broken = false;
        for (i, t) in s.targets.iter().filter(|t| !t.junk).enumerate() {
            self.push(if i > 0 { ", " } else { " " });
            let level = self.level()?;
            let result = level.result.and_then(|r| r.get(i));
            let (label, named) = (result.map_or(&*t.name, |c| &c.name), level.named);
            let new = self.apart(|p| {
                let own = match &t.expr {
                    e if column_of(e).is_some() => Some(p.column(e)?),
                    e => {
                        p.expr(e, true)?;
                        p.row_type(e)?;
                        (!named).then(|| "?column?".to_string())
                    }
                };
                if own.as_deref() != Some(label) {
                    p.push(&format!(" AS {}", quote_ident(label)));
                }
                Ok(())
            })?;
            self.wrapped(&new, i > 0, broken)?;
            broken = new.strip_prefix('\n').unwrap_or(&new).contains('\n');
        }
        Ok(())
    }

    /// `get_variable`: writes the column `e` and gives its name.
    pub(super) fn column(&mut self, e: &Expr) -> SqlResult<String> {
        let (id, system) = column_of(e).ok_or_else(lost)?;
        let mut found = None;
        for l in self.levels.iter().rev() {
            if let Some((at, i)) = l.entries.find(id) {
                let e = &l.entries.all[at];
                let name = system.map(str::to_string).or_else(|| e.columns[i].clone());
                found = Some((l, e.name.clone(), name.unwrap_or("?dropped?column?".into())));
                break;
            }
        }
        let (level, of, name) = found.ok_or_else(lost)?;
        // A name alone would be taken for that of another entry of the select list.
        let other = |(i, t): (usize, &drawn::Listed)| {
            let result = level.result.and_then(|r| r.get(i));
            let shown = result.map_or(&*t.name, |c| &c.name);
            shown == name && t.expr != *e
        };
        let here = self.levels.last().ok_or_else(lost)?;
        let targets = here.select.iter().flat_map(|s| &s.targets);
        let mut targets = targets.filter(|t| !t.junk).enumerate();
        let prefix = here.prefix || (here.ordering && !here.grouping && targets.any(other));
        if let Some(of) = of.filter(|_| prefix) {
            self.push(&quote_ident(&of));
            self.push(".");
        }
        self.push(&quote_ident(&name));
        Ok(name)
    }

    /// `get_rule_orderby` of the query itself.
    fn order(&mut self, q: &'a Query) -> SqlResult<()> {
        for (i, &(at, desc, nulls_first)) in q.order.iter().enumerate() {
            self.push(if i > 0 { ", " } else { "" });
            match &q.body {
                Body::Select(s) => self.key(&s.targets[at].expr)?,
                Body::Set(_) => self.push(&(at + 1).to_string()),
            }
            self.sorted(desc, nulls_first);
        }
        Ok(())
    }

    /// How a key is sorted, where it is not as always.
    pub(super) fn sorted(&mut self, desc: bool, nulls_first: bool) {
        self.push(match (desc, nulls_first) {
            (false, false) => "",
            (false, true) => " NULLS FIRST",
            (true, true) => " DESC",
            (true, false) => " DESC NULLS LAST",
        });
    }

    /// `get_rule_sortgroupclause`.
    pub(super) fn key(&mut self, e: &Expr) -> SqlResult<()> {
        if let Some(value) = literal(e)
            && !super::value::is_read_as_float(value, e.ty())
        {
            // A number alone would be a place in the select list.
            return self.labelled(value, e.ty());
        }
        if column_of(e).is_some() {
            let level = self.level()?;
            let was = std::mem::replace(&mut level.ordering, true);
            self.column(e)?;
            self.level()?.ordering = was;
            return Ok(());
        }
        let parens = (self.pretty && !is_whole(e)) || is_call(e);
        self.push(if parens { "(" } else { "" });
        self.expr(e, true)?;
        self.push(if parens { ")" } else { "" });
        Ok(())
    }

    /// Whether `e` is a query for its one value, which `ARRAY(..)` is not.
    pub(super) fn is_scalar(&self, e: &Expr) -> SqlResult<bool> {
        let Expr::Subquery {
            kind: SubqueryKind::Scalar,
            rel,
            ..
        } = e
        else {
            return Ok(false);
        };
        let sublinks = self.about()?.sublinks;
        let found = number(rel).and_then(|n| sublinks.get(n));
        Ok(!found.ok_or_else(lost)?.array)
    }

    /// `get_sublink_expr`.
    pub(super) fn sublink(&mut self, kind: &SubqueryKind, rel: &Rel) -> SqlResult<()> {
        let sublinks = self.about()?.sublinks;
        let found = number(rel).and_then(|n| sublinks.get(n));
        let Sublink {
            query,
            array,
            compared,
        } = found.ok_or_else(lost)?;
        self.push(if *array { "ARRAY(" } else { "(" });
        let end = match kind {
            SubqueryKind::Exists => {
                self.push("EXISTS (");
                "))"
            }
            SubqueryKind::Any { args, .. } => {
                match &args[..] {
                    [arg] => self.part(arg, true, Kind::Other, true)?,
                    row => {
                        self.push("(");
                        self.list(row)?;
                        self.push(")");
                    }
                }
                let (op, all) = compared.as_ref().ok_or_else(lost)?;
                match (&op[..], all) {
                    ("=", false) => self.push(" IN ("),
                    (op, false) => self.push(&format!(" {op} ANY (")),
                    (op, true) => self.push(&format!(" {op} ALL (")),
                }
                "))"
            }
            SubqueryKind::Scalar => ")",
        };
        self.query(query, None, false)?;
        self.push(end);
        Ok(())
    }
}
