//! `FROM` of a query that is written back, and its aggregates and windows (`get_from_clause`,
//! `get_agg_expr`, `get_windowfunc_expr`).

use pscale_exec::expr::{Exclude, FrameMode};
use pscale_exec::func::quote_ident;

use super::query::MORE;
use super::{Printer, function};
use crate::bind::drawn::{Call, From, Item, Join, Listed, Select, What};
use crate::error::{SqlError, SqlResult};
use crate::ir::{AggCall, Expr, Form, FrameBound, JoinKind, SortKey, WindowFrame};
use crate::types::{ANY, SqlType, type_name_with_typmod};

fn lost() -> SqlError {
    SqlError::internal("a part of a view's query is not known")
}

/// The function that gives the elements of an array.
const UNNEST: u32 = 2331;

impl<'a> Printer<'a> {
    pub(super) fn from(&mut self, all: &'a [From]) -> SqlResult<()> {
        // The places of the entries, of which a join has one for each side before its own.
        let mut next = 0;
        for (i, f) in all.iter().enumerate() {
            if i == 0 {
                self.clause(" FROM ", 2);
                self.entry_of(f, &mut next)?;
                continue;
            }
            self.push(", ");
            let new = self.apart(|p| p.entry_of(f, &mut next))?;
            self.wrapped(&new, true, false)?;
        }
        Ok(())
    }

    fn entry_of(&mut self, f: &'a From, next: &mut usize) -> SqlResult<()> {
        match f {
            From::Item(i) => self.item(i, next),
            From::Join(j) => self.join(j, next),
        }
    }

    /// Whether `s` is nothing but its `VALUES`, whose columns are called as they are
    /// (`get_simple_values_rte`).
    pub(super) fn only_values(&mut self, s: &'a Select) -> SqlResult<Option<&'a [Vec<Expr>]>> {
        let [From::Item(item)] = &s.from[..] else {
            return Ok(None);
        };
        let What::Values(rows) = &item.what else {
            return Ok(None);
        };
        let result = self.level()?.result;
        let same = |i: usize, t: &Listed| {
            let own = item.cols.get(i).and_then(|c| c.name.as_deref());
            let shown = result.and_then(|r| r.get(i)).map_or(&*t.name, |c| &c.name);
            own == Some(shown)
        };
        let all = { s.targets.iter().enumerate() }.all(|(i, t)| same(i, t));
        Ok(all.then_some(&rows[..]))
    }

    pub(super) fn values(&mut self, rows: &[Vec<Expr>]) -> SqlResult<()> {
        self.push("VALUES ");
        for (i, row) in rows.iter().enumerate() {
            self.push(if i > 0 { ", (" } else { "(" });
            for (i, e) in row.iter().enumerate() {
                self.push(if i > 0 { "," } else { "" });
                self.expr(e, false)?;
                self.row_type(e)?;
            }
            self.push(")");
        }
        Ok(())
    }

    fn item(&mut self, i: &'a Item, next: &mut usize) -> SqlResult<()> {
        let at = *next;
        *next += 1;
        let entry = self.level()?.entries.all.get(at).ok_or_else(lost)?;
        let (name, lists) = (entry.name.clone().unwrap_or_default(), entry.lists);
        let columns: Vec<String> = entry.today.iter().map(|c| c.0.clone()).collect();
        let mut shows = i.alias.is_some() || lists;
        let mut defines: Option<&[(String, SqlType)]> = None;
        self.push(if i.lateral { "LATERAL " } else { "" });
        match &i.what {
            What::Relation {
                schema,
                name: own,
                only,
            } => {
                self.push(if *only { "ONLY " } else { "" });
                self.relation(schema, own)?;
                shows |= name != *own;
            }
            What::With(own) => {
                self.push(&quote_ident(own));
                shows |= name != *own;
            }
            What::Query(q) => {
                self.push("(");
                self.query(q, None, true)?;
                self.push(")");
                shows = true;
            }
            What::Values(rows) => {
                self.push("(");
                self.values(rows)?;
                self.push(")");
                shows = true;
            }
            What::Functions { calls, ordinality } => {
                match &calls[..] {
                    [one] if one.columns.is_empty() || !ordinality => {
                        self.table_call(&one.expr)?;
                        defines = Some(&one.columns).filter(|c| !c.is_empty()).map(|c| &**c);
                    }
                    all => self.calls(all)?,
                }
                self.push(if *ordinality { " WITH ORDINALITY" } else { "" });
                shows = true;
            }
        }
        if shows {
            self.push(" ");
            self.push(&quote_ident(&name));
        }
        match defines {
            Some(own) => self.definitions(columns.iter().zip(own.iter().map(|c| c.1))),
            None if lists => self.names(&columns),
            None => {}
        }
        Ok(())
    }

    /// `(a integer, b text)`.
    fn definitions<'n>(&mut self, columns: impl Iterator<Item = (&'n String, SqlType)>) {
        let one = |(n, ty): (&String, SqlType)| {
            format!("{} {}", quote_ident(n), type_name_with_typmod(ty))
        };
        let all: Vec<_> = columns.map(one).collect();
        self.push(&format!("({})", all.join(", ")));
    }

    /// Several functions, or one that `WITH ORDINALITY` must not be taken for a part of.
    fn calls(&mut self, all: &'a [Call]) -> SqlResult<()> {
        let unnested = |c: &'a Call| match &c.expr {
            Expr::Set { oid, args, .. } if *oid == UNNEST && c.columns.is_empty() => Some(args),
            _ => None,
        };
        let unnested: Option<Vec<_>> = all.iter().map(unnested).collect();
        if let Some(args) = unnested {
            self.push("UNNEST(");
            for (i, e) in args.into_iter().flatten().enumerate() {
                self.push(if i > 0 { ", " } else { "" });
                self.expr(e, true)?;
            }
            self.push(")");
            return Ok(());
        }
        self.push("ROWS FROM(");
        for (i, c) in all.iter().enumerate() {
            self.push(if i > 0 { ", " } else { "" });
            self.table_call(&c.expr)?;
            if !c.columns.is_empty() {
                self.push(" AS ");
                self.definitions(c.columns.iter().map(|(n, ty)| (n, *ty)));
            }
        }
        self.push(")");
        Ok(())
    }

    /// `get_rule_expr_funccall`: what is no call for the grammar becomes one.
    fn table_call(&mut self, e: &Expr) -> SqlResult<()> {
        match e {
            Expr::Cast { form, ty, .. } if !matches!(form, Form::Called(_) | Form::Keyword(_)) => {
                self.push("CAST(");
                self.expr(e, false)?;
                self.push(&format!(" AS {})", type_name_with_typmod(*ty)));
                Ok(())
            }
            _ => self.expr(e, true),
        }
    }

    fn join(&mut self, j: &'a Join, next: &mut usize) -> SqlResult<()> {
        let parens = !self.pretty || j.alias.is_some();
        self.push(if parens { "(" } else { "" });
        // What is within it is reached past its alias.
        let own = *next + entries_of(&j.left) + entries_of(&j.right);
        self.level()?.entries.within.push(own);
        self.entry_of(&j.left, next)?;
        self.clause(
            match j.kind {
                JoinKind::Left => " LEFT JOIN ",
                JoinKind::Right => " RIGHT JOIN ",
                JoinKind::Full => " FULL JOIN ",
                _ if j.on.is_none() && j.using.is_empty() => " CROSS JOIN ",
                _ => " JOIN ",
            },
            MORE,
        );
        let right = self.pretty && matches!(&j.right, From::Join(r) if r.alias.is_none());
        self.push(if right { "(" } else { "" });
        self.entry_of(&j.right, next)?;
        self.push(if right { ")" } else { "" });
        let entry = self.level()?.entries.all.get(own).ok_or_else(lost)?;
        let (name, lists, using) = (entry.name.clone(), entry.lists, entry.using.clone());
        let columns: Vec<String> = entry.today.iter().map(|c| c.0.clone()).collect();
        if !using.is_empty() {
            self.push(" USING ");
            self.names(&using);
            if let Some(a) = &j.using_alias {
                self.push(&format!(" AS {}", quote_ident(a)));
            }
        } else if let Some(e) = &j.on {
            self.push(" ON ");
            self.grouped(|p| p.expr(e, false))?;
        } else if j.kind != JoinKind::Inner {
            self.push(" ON TRUE");
        }
        self.push(if parens { ")" } else { "" });
        self.level()?.entries.within.pop();
        *next += 1;
        if let Some(name) = name {
            self.push(&format!(" {}", quote_ident(&name)));
            if lists {
                self.names(&columns);
            }
        }
        Ok(())
    }

    fn sort_keys(&mut self, keys: &[SortKey]) -> SqlResult<()> {
        for (i, k) in keys.iter().enumerate() {
            self.push(if i > 0 { ", " } else { "" });
            self.key(&k.expr)?;
            self.sorted(k.descending, k.nulls_first);
        }
        Ok(())
    }

    /// The aggregate numbered `index` of the query that is written.
    pub(super) fn aggregate(&mut self, index: usize) -> SqlResult<()> {
        let select = self.level()?.select.ok_or_else(lost)?;
        let a: &'a AggCall = select.aggs.get(index).ok_or_else(lost)?;
        self.push(&quote_ident(function(a.oid)));
        self.push(if a.distinct { "(DISTINCT " } else { "(" });
        let within = crate::pgcat::pg().procs.iter().find(|p| p.oid == a.oid);
        let within = within.is_some_and(|p| p.direct_args().is_some());
        if within {
            self.arguments(a.oid, &a.direct.iter().collect::<Vec<_>>())?;
            self.push(") WITHIN GROUP (ORDER BY ");
        } else {
            let args: Vec<&Expr> = a.arg.iter().chain(&a.second).collect();
            match args.is_empty() {
                true => self.push("*"),
                false => self.arguments(a.oid, &args)?,
            }
            self.push(if a.order.is_empty() { "" } else { " ORDER BY " });
        }
        self.sort_keys(&a.order)?;
        self.filter(a.filter.as_ref())?;
        self.push(")");
        Ok(())
    }

    fn filter(&mut self, e: Option<&Expr>) -> SqlResult<()> {
        if let Some(e) = e {
            self.push(") FILTER (WHERE ");
            self.expr(e, false)?;
        }
        Ok(())
    }

    /// `args`; what the function takes of any type keeps the one it has.
    fn arguments(&mut self, oid: u32, args: &[&Expr]) -> SqlResult<()> {
        let p = crate::pgcat::pg().procs.iter().find(|p| p.oid == oid);
        for (i, e) in args.iter().enumerate() {
            self.push(if i > 0 { ", " } else { "" });
            let any = p.is_some_and(|p| p.args.get(i) == Some(&ANY));
            match e {
                Expr::Cast { arg, .. } if any && super::value::untyped(e) => {
                    self.expr(arg, true)?
                }
                _ => self.expr(e, true)?,
            }
        }
        Ok(())
    }

    /// The call of a window function numbered `index`.
    pub(super) fn window_call(&mut self, index: usize) -> SqlResult<()> {
        let select = self.level()?.select.ok_or_else(lost)?;
        let (window, call) = select.calls.get(index).ok_or_else(lost)?;
        self.push(&quote_ident(function(call.oid)));
        self.push("(");
        match call.aggregate && call.args.is_empty() {
            true => self.push("*"),
            false => self.arguments(call.oid, &call.args.iter().collect::<Vec<_>>())?,
        }
        self.filter(call.filter.as_ref())?;
        self.push(") OVER ");
        match select.windows.get(*window) {
            Some(w) if !w.name.is_empty() => {
                self.push(&quote_ident(&w.name));
                Ok(())
            }
            _ => self.window(select, *window),
        }
    }

    /// `get_rule_windowclause`.
    pub(super) fn windows(&mut self, s: &'a Select) -> SqlResult<()> {
        let named = s.windows.iter().enumerate();
        let named = named.filter(|(_, w)| !w.name.is_empty());
        for (i, (at, w)) in named.enumerate() {
            match i {
                0 => self.clause(" WINDOW ", 1),
                _ => self.push(", "),
            }
            self.push(&format!("{} AS ", quote_ident(&w.name)));
            self.window(s, at)?;
        }
        Ok(())
    }

    /// `get_rule_windowspec`.
    fn window(&mut self, s: &'a Select, at: usize) -> SqlResult<()> {
        let w = s.windows.get(at).ok_or_else(lost)?;
        let key = |n: usize| s.keys.get(n).ok_or_else(lost);
        let mut parts: Vec<String> = Vec::new();
        if !w.of.is_empty() {
            parts.push(quote_ident(&w.of));
        } else if !w.partition.is_empty() {
            parts.push(self.apart(|p| {
                p.push("PARTITION BY ");
                for (i, (n, ..)) in w.partition.iter().enumerate() {
                    p.push(if i > 0 { ", " } else { "" });
                    p.key(key(*n)?)?;
                }
                Ok(())
            })?);
        }
        if !w.order.is_empty() && !w.ordered_by_it {
            parts.push(self.apart(|p| {
                p.push("ORDER BY ");
                for (i, &(n, desc, nulls_first)) in w.order.iter().enumerate() {
                    p.push(if i > 0 { ", " } else { "" });
                    p.key(key(n)?)?;
                    p.sorted(desc, nulls_first);
                }
                Ok(())
            })?);
        }
        if w.has_frame() {
            parts.push(self.apart(|p| p.frame(&w.frame, w.is_between()))?);
        }
        self.push(&format!("({})", parts.join(" ")));
        Ok(())
    }

    fn frame(&mut self, f: &WindowFrame, between: bool) -> SqlResult<()> {
        self.push(match f.mode {
            FrameMode::Range => "RANGE ",
            FrameMode::Rows => "ROWS ",
            FrameMode::Groups => "GROUPS ",
        });
        self.push(if between { "BETWEEN " } else { "" });
        self.bound(&f.start)?;
        if between {
            self.push(" AND ");
            self.bound(&f.end)?;
        }
        self.push(match f.exclude {
            Exclude::Nothing => "",
            Exclude::Row => " EXCLUDE CURRENT ROW",
            Exclude::Group => " EXCLUDE GROUP",
            Exclude::Ties => " EXCLUDE TIES",
        });
        Ok(())
    }

    fn bound(&mut self, b: &FrameBound) -> SqlResult<()> {
        let (by, word) = match b {
            FrameBound::First => (None, "UNBOUNDED PRECEDING"),
            FrameBound::Preceding(e) => (Some(e), " PRECEDING"),
            FrameBound::Current => (None, "CURRENT ROW"),
            FrameBound::Following(e) => (Some(e), " FOLLOWING"),
            FrameBound::Last => (None, "UNBOUNDED FOLLOWING"),
        };
        if let Some(e) = by {
            self.expr(e, false)?;
        }
        self.push(word);
        Ok(())
    }
}

/// How many entries `f` has.
fn entries_of(f: &From) -> usize {
    match f {
        From::Item(_) => 1,
        From::Join(j) => entries_of(&j.left) + entries_of(&j.right) + 1,
    }
}
