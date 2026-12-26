//! Functions that give rows: `transformRangeFunction` for those in `FROM`, and those in a select
//! list, which `split_pathtarget_at_srfs` takes out of its expressions.

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{FuncCall, Node, RangeFunction};
use pscale_exec::sets::SetFunc;
use std::sync::Arc;

use super::{Binder, Clause, Item, ScopeCol, inner, last_name, location};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{Expr, Form, Rel, SetCall, SortKey};
use crate::pgcat::ProcRow;
use crate::types::{INT8, RECORD, SqlType, subscript_type};

const LATERAL_HINT: &str =
    "You might be able to move the set-returning function into a LATERAL FROM item.";

/// `string_to_table`, as the `string_to_array` whose elements are its rows.
fn split_to_array(oid: u32) -> Option<u32> {
    match oid {
        6160 => Some(394),
        6161 => Some(376),
        _ => None,
    }
}

/// Whether the function that gives rows with this OID can run: one whose columns the query
/// says only as an item of `FROM`.
pub(super) fn is_known(oid: u32, clause: Clause) -> bool {
    let one = |f: SetFunc| !matches!(f, SetFunc::Records(_));
    split_to_array(oid).is_some()
        || SetFunc::by_oid(oid).is_some_and(|f| clause == Clause::FromFunction || one(f))
}

/// The columns that `func` names in the rows it makes of `args`.
fn columns(func: SetFunc, args: &[Expr]) -> Vec<(&'static str, SqlType)> {
    let own = func.columns().iter();
    let mut all: Vec<_> = own.map(|(n, t)| (*n, SqlType::new(t.kind.oid()))).collect();
    let element = args.first().and_then(|a| subscript_type(a.ty().oid));
    if func == SetFunc::Numbered
        && let Some(element) = element
    {
        all[0].1 = SqlType::new(element);
    }
    all
}

/// The columns of the rows that `e` gives, if it is a call that gives rows of several and no field
/// of them is chosen yet.
pub(super) fn fields(e: &Expr) -> Vec<(&'static str, SqlType)> {
    match e {
        Expr::Set { oid, args, ty, .. } if ty.oid == RECORD => {
            SetFunc::by_oid(*oid).map_or(Vec::new(), |f| columns(f, args))
        }
        _ => Vec::new(),
    }
}

/// Whether the function with this OID returns `record`, whose columns the query says.
pub(super) fn is_record(oid: u32) -> bool {
    matches!(SetFunc::by_oid(oid), Some(SetFunc::Records(_)))
}

/// Whether it gives one record, of columns that it names.
pub(super) fn is_one(oid: u32) -> bool {
    matches!(SetFunc::by_oid(oid), Some(SetFunc::Told(t)) if t.is_one())
}

const UNNEST: u32 = 2331;

/// The names and types of the columns a call gives.
type Names = Vec<(Arc<str>, SqlType)>;

/// One row of no columns: what a query without `FROM` reads.
pub(crate) fn one_row() -> Rel {
    Rel::Values {
        rows: vec![Vec::new()],
        cols: Vec::new(),
    }
}

/// No rows at all.
pub(super) fn unreachable_rows() -> Rel {
    Rel::Values {
        rows: Vec::new(),
        cols: Vec::new(),
    }
}

/// `unnest(a, b, ..)` with nothing else about it: one call for each argument.
fn is_unnest_of_many(c: &FuncCall) -> bool {
    c.funcname.len() == 1
        && last_name(&c.funcname) == "unnest"
        && c.args.len() > 1
        && c.agg_order.is_empty()
        && c.agg_filter.is_none()
        && c.over.is_none()
        && !c.agg_star
        && !c.agg_distinct
        && !c.func_variadic
}

impl Binder<'_> {
    /// A call of `p`, which gives rows, where one may stand (`check_srf_call_placement`), with
    /// its arguments coerced; `before` is how many such calls there were before those in them.
    pub(super) fn set_call(
        &mut self,
        p: &ProcRow,
        args: Vec<Expr>,
        ty: SqlType,
        loc: i32,
        (before, field): (usize, bool),
    ) -> SqlResult<Expr> {
        if self.clause == Clause::FromFunction
            && let Some(&at) = self.set_calls.get(before..).and_then(<[i32]>::last)
        {
            return Err(self.nested_in_from(at));
        }
        if let Some(what) = self.clause.set_error() {
            return Err(self.err_at(
                SqlState::FEATURE_NOT_SUPPORTED,
                format!("set-returning functions are not allowed in {what}"),
                loc,
            ));
        }
        self.set_calls.push(loc);
        let several = fields(&Expr::Set {
            oid: p.oid,
            args: args.clone(),
            column: 0,
            ty,
        });
        if !several.is_empty() && !field && self.clause != Clause::FromFunction {
            if args.iter().any(Expr::draws) {
                return Err(SqlError::unsupported(
                    "a record of a function of changing values",
                ));
            }
            let each = several.iter().enumerate().map(|(i, (name, ty))| {
                let one = Expr::Set {
                    oid: p.oid,
                    args: args.clone(),
                    column: i as u16,
                    ty: *ty,
                };
                (*name, one)
            });
            let row = self.row_of_sets(each.collect());
            // One that is drawn is written as it was.
            return Ok(match self.drawing {
                Some(_) => Expr::Set {
                    oid: p.oid,
                    args,
                    column: 0,
                    ty: row.ty(),
                },
                None => row,
            });
        }
        if let Some(oid) = split_to_array(p.oid).filter(|_| self.drawing.is_none()) {
            let array = Expr::Func {
                oid,
                args,
                ty: SqlType::new(crate::types::array_type(ty.oid).unwrap_or(ty.oid)),
                form: Form::Plain,
            };
            return Ok(Expr::Set {
                oid: UNNEST,
                args: vec![array],
                column: 0,
                ty,
            });
        }
        Ok(Expr::Set {
            oid: p.oid,
            args,
            column: 0,
            ty,
        })
    }

    fn nested_in_from(&self, at: i32) -> SqlError {
        self.err_at(
            SqlState::FEATURE_NOT_SUPPORTED,
            "set-returning functions must appear at top level of FROM",
            at,
        )
    }

    /// Refuses a function that gives rows inside `what`, if one was bound since there were
    /// `before`.
    pub(super) fn no_sets_in(&self, before: usize, what: &str) -> SqlResult<()> {
        match self.set_calls.get(before..).and_then(<[i32]>::last) {
            Some(&at) => Err(self
                .err_at(SqlState::FEATURE_NOT_SUPPORTED, what.to_string(), at)
                .with_hint(LATERAL_HINT)),
            None => Ok(()),
        }
    }

    /// `rel` with the calls that give rows in `exprs` beside each of its rows, their columns in
    /// the calls' places. Calls that take no other's rows go in step; one that does, after it.
    pub(super) fn expand_sets(&mut self, mut rel: Rel, exprs: &mut [&mut Expr]) -> Rel {
        loop {
            let mut sets = Vec::new();
            for e in exprs.iter_mut() {
                self.take_sets(e, &mut sets);
            }
            if sets.is_empty() {
                return rel;
            }
            rel = Rel::Expand {
                input: Box::new(rel),
                sets,
                ordinality: None,
                outer: false,
                on: None,
            };
        }
    }

    /// `make_sort_input_target`: sorts `rel` by the targets of `order` before any function in the
    /// others gives its rows, so that a `LIMIT` stops those; the keys' targets become columns.
    pub(super) fn sort_before_sets(
        &mut self,
        rel: Rel,
        order: &[(usize, bool, bool, i32)],
        targets: &mut [super::target::Target],
    ) -> Rel {
        let mut exprs = Vec::new();
        for (at, (i, ..)) in order.iter().enumerate() {
            if order[..at].iter().any(|k| k.0 == *i) {
                continue;
            }
            let t = &mut targets[*i];
            let id = self.new_col("", &t.name);
            let ty = t.expr.ty();
            exprs.push((id, std::mem::replace(&mut t.expr, Expr::Col { id, ty })));
        }
        let keys = order.iter().map(|(i, desc, nulls_first, _)| SortKey {
            expr: targets[*i].expr.clone(),
            descending: *desc,
            nulls_first: *nulls_first,
        });
        let keys = keys.collect();
        let mut read = Vec::new();
        targets.iter().for_each(|t| t.expr.columns(&mut read));
        let beside = rel.output().into_iter().filter(|(id, _)| read.contains(id));
        exprs.extend(beside.map(|(id, ty)| (id, Expr::Col { id, ty })));
        Rel::Sort {
            input: Box::new(Rel::Project {
                input: Box::new(rel),
                exprs,
            }),
            keys,
        }
    }

    /// Moves the innermost calls of `e` to `out`; whether it held any.
    fn take_sets(&mut self, e: &mut Expr, out: &mut Vec<SetCall>) -> bool {
        let mut found = false;
        for c in e.children_mut() {
            found |= self.take_sets(c, out);
        }
        if found {
            return true;
        }
        let Expr::Set {
            oid,
            args,
            column,
            ty,
        } = e
        else {
            return false;
        };
        let func = SetFunc::by_oid(*oid).unwrap_or(SetFunc::Row);
        let (at, args, ty) = (usize::from(*column), std::mem::take(args), *ty);
        // Calls of which each reads another field of the same rows are one.
        let shared = !args.iter().any(Expr::draws);
        let same = |c: &&SetCall| {
            let all = c.args.iter().zip(&args);
            c.func == func && all.into_iter().all(|(a, b)| super::target::same(a, b))
        };
        let had = out.iter().filter(|_| func.columns().len() > 1 && shared);
        let id = match had.into_iter().find(same) {
            Some(c) => c.cols[at].0,
            None => {
                let own = columns(func, &args).into_iter();
                let mut cols: Vec<_> = own.map(|c| (self.new_col("", c.0), c.1)).collect();
                if cols.is_empty() {
                    cols.push((self.new_col("", "?column?"), ty));
                }
                let id = cols[at].0;
                out.push(SetCall { func, args, cols });
                id
            }
        };
        *e = Expr::Col { id, ty };
        true
    }

    /// One function of a `FROM` item: the call, and its columns' names and types.
    fn table_function(&mut self, n: &Node) -> SqlResult<(SetCall, Names)> {
        let name = super::target::figure_colname(n).0;
        let before = self.set_calls.len();
        let e = self.expr(n)?;
        let e = self.resolve_unknown_as_text(e);
        self.draw_call(&e);
        let ty = e.ty();
        if ty.oid == RECORD
            && fields(&e).is_empty()
            && !matches!(&e, Expr::Set { oid, .. } if is_record(*oid))
        {
            // Its fields would be the columns.
            return Err(SqlError::unsupported(
                "a function of rows of a table in FROM",
            ));
        }
        let (func, args) = match e {
            Expr::Set { oid, args, .. } => (SetFunc::by_oid(oid).unwrap_or(SetFunc::Row), args),
            e => {
                if let Some(&at) = self.set_calls.get(before..).and_then(<[i32]>::last) {
                    return Err(self.nested_in_from(at));
                }
                (SetFunc::Row, vec![e])
            }
        };
        let own = columns(func, &args).into_iter();
        let mut cols: Names = own.map(|(n, t)| (Arc::from(n), t)).collect();
        if cols.is_empty() {
            cols.push((name.into(), ty));
        }
        let call = SetCall {
            func,
            args,
            cols: Vec::new(),
        };
        Ok((call, cols))
    }

    /// `transformRangeFunction` and `addRangeTableEntryForFunction`. A function in `FROM` is
    /// implicitly LATERAL: it reads the items before it that a join lets it reach.
    pub(super) fn range_function(&mut self, f: &RangeFunction) -> SqlResult<(Rel, Vec<Item>)> {
        self.reaching(|b| b.range_function_rel(f))
    }

    /// What `bind` gives with the items before it in `FROM` that a join lets it reach visible.
    pub(super) fn reaching<T>(&mut self, bind: impl FnOnce(&mut Self) -> T) -> T {
        let sc = self.scope();
        let blocked = sc.blocked.len();
        let target = sc.target.iter().map(|i| (i.clone(), true));
        sc.blocked.extend(target);
        let (reached, rest): (Vec<_>, Vec<_>) = sc.hidden.iter().cloned().partition(|(_, ok)| *ok);
        sc.items.extend(reached.into_iter().map(|(i, _)| i));
        sc.blocked.extend(rest.into_iter().map(|(i, _)| (i, false)));
        let bound = bind(self);
        let sc = self.scope();
        sc.items.clear();
        sc.blocked.truncate(blocked);
        bound
    }

    fn range_function_rel(&mut self, f: &RangeFunction) -> SqlResult<(Rel, Vec<Item>)> {
        let saved = std::mem::replace(&mut self.clause, Clause::FromFunction);
        let mut calls = Vec::with_capacity(f.functions.len());
        let drawn = self.drawn_calls();
        // Where each call is, and its column definition list.
        let mut lists: Vec<(i32, &[Node])> = Vec::with_capacity(f.functions.len());
        for pair in &f.functions {
            let Some(N::List(pair)) = inner(pair) else {
                continue;
            };
            let [call, own @ ..] = &pair.items[..] else {
                continue;
            };
            let own = match own.first().and_then(inner) {
                Some(N::List(own)) => &own.items[..],
                _ => &[],
            };
            match inner(call) {
                Some(N::FuncCall(c)) if is_unnest_of_many(c) && own.is_empty() => {
                    let name = |s: &str| Node {
                        node: Some(N::String(pg_query::protobuf::String { sval: s.into() })),
                    };
                    for a in &c.args {
                        let one = FuncCall {
                            funcname: vec![name("pg_catalog"), name("unnest")],
                            args: vec![a.clone()],
                            ..(**c).clone()
                        };
                        calls.push(self.table_function(&Node {
                            node: Some(N::FuncCall(Box::new(one))),
                        })?);
                        lists.push((location(call), own));
                    }
                }
                _ => {
                    calls.push(self.table_function(call)?);
                    if !own.is_empty() && !f.coldeflist.is_empty() {
                        return Err(self.two_lists(f));
                    }
                    lists.push((location(call), own));
                }
            }
        }
        self.clause = saved;
        if !f.coldeflist.is_empty() {
            self.one_list(f, calls.len())?;
            lists.iter_mut().for_each(|l| l.1 = &f.coldeflist);
        }
        let first = lists.first().map_or(-1, |l| l.0);
        let mut defined = Vec::new();
        for ((call, cols), (at, list)) in calls.iter_mut().zip(lists) {
            self.define_columns(call, cols, list, at)?;
            if self.drawing.is_some() {
                let own = cols.iter().filter(|_| !list.is_empty());
                defined.push(own.map(|(n, ty)| (n.to_string(), *ty)).collect());
            }
        }
        let together = calls.iter().map(|(_, cols)| cols.len()).sum::<usize>();
        self.few_columns(together + usize::from(f.ordinality), first)?;
        let alias = f.alias.as_ref().map(|a| a.aliasname.as_str());
        let first = f.functions.first().and_then(inner).and_then(|l| match l {
            N::List(l) => l.items.first().map(|n| super::target::figure_colname(n).0),
            _ => None,
        });
        let item_name = alias.or(first).unwrap_or("").to_string();
        // chooseScalarFunctionAlias: the only column of the only function has the alias's name,
        // unless the function names it.
        if let ([(call, cols)], Some(alias)) = (&mut calls[..], alias)
            && call.func.columns().is_empty()
            && !matches!(call.func, SetFunc::Records(_))
            && let [(name, _)] = &mut cols[..]
        {
            *name = alias.into();
        }
        let mut base: Vec<Arc<str>> = calls
            .iter()
            .flat_map(|(_, cols)| cols.iter().map(|(n, _)| Arc::clone(n)))
            .collect();
        if f.ordinality {
            base.push("ordinality".into());
        }
        let scalar = !f.ordinality
            && matches!(&calls[..], [(call, cols)] if cols.len() == 1
                && !matches!(call.func, SetFunc::Records(_)));
        let mut names = self
            .alias_names(base, f.alias.as_ref(), "table")?
            .into_iter();
        let mut cols = Vec::new();
        let mut sets = Vec::with_capacity(calls.len());
        for (mut call, own) in calls {
            for ((_, ty), name) in own.into_iter().zip(&mut names) {
                let id = self.new_col(&item_name, &name);
                call.cols.push((id, ty));
                cols.push(ScopeCol { name, id, ty });
            }
            sets.push(call);
        }
        let ordinality = names.next().map(|name| {
            let id = self.new_col(&item_name, &name);
            let ty = SqlType::new(INT8);
            cols.push(ScopeCol { name, id, ty });
            id
        });
        self.entry(Some(&item_name), super::locks::Kind::Function);
        let item = Item {
            name: Some(item_name),
            table: None,
            schema: None,
            table_schema: None,
            cols,
            rel_visible: true,
            scalar,
            cols_visible: true,
            join: false,
            whole: super::Whole::default(),
        };
        self.draw_functions(f, &item, drawn, defined);
        let rel = Rel::Expand {
            input: Box::new(one_row()),
            sets,
            ordinality,
            outer: false,
            on: None,
        };
        Ok((rel, vec![item]))
    }
}
