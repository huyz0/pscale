//! What the binder notes of a query while it is drawn.

use pg_query::protobuf::{Alias, CteMaterialize, JoinExpr, RangeVar, SelectStmt, SetOperation};

use super::super::locks::Locked;
use super::super::{Binder, Item as Reached, OutputColumn, string};
use super::{Body, Call, Column, From, Item, Join, Listed, Merged, Query, Select, Side, Sublink};
use super::{What, With};
use crate::catalog::TableDef;
use crate::ir::{ColId, Expr, JoinKind, Rel, SortKey};
use crate::types::SqlType;

/// The clauses around a query's body.
#[derive(Default)]
pub(in crate::bind) struct Around<'a> {
    pub order: &'a [(usize, bool, bool, i32)],
    pub offset: Option<&'a Expr>,
    pub limit: Option<&'a Expr>,
    pub locks: Vec<Locked>,
}

impl Around<'_> {
    fn over(&self, body: Body) -> Query {
        Query {
            body,
            order: { self.order.iter() }
                .map(|(i, desc, nulls_first, _)| (*i, *desc, *nulls_first))
                .collect(),
            offset: self.offset.cloned(),
            limit: self.limit.cloned(),
            locks: self.locks.clone(),
            ..Query::default()
        }
    }
}

/// An item or join of `from`, the one that is number `at` there, or all without one, is locked by the
/// query around it as `by` says: a query there locks what it does no weaker, though what it has not said
/// itself is not told of. `at` counts down over what is passed.
fn strengthen(from: &mut From, at: &mut Option<usize>, by: Locked) {
    let item = match from {
        From::Join(j) => {
            strengthen(&mut j.left, at, by);
            strengthen(&mut j.right, at, by);
            None
        }
        From::Item(item) => Some(item),
    };
    let is_it = match at {
        None => true,
        Some(n) => {
            let is_it = *n == 0;
            *n = n.wrapping_sub(1);
            is_it
        }
    };
    if let Some(item) = item
        && is_it
        && let What::Query(q) = &mut item.what
    {
        for l in &mut q.locks {
            l.strength = l.strength.max(by.strength);
            l.held = l.held.max(by.held);
        }
        if let Body::Select(s) = &mut q.body {
            s.from.iter_mut().for_each(|f| strengthen(f, &mut None, by));
        }
    }
}

/// The names that `alias` gives to columns.
fn given(alias: Option<&Alias>) -> Vec<String> {
    let names = alias.map(|a| a.colnames.iter().filter_map(string));
    names.into_iter().flatten().map(str::to_string).collect()
}

impl Binder<'_> {
    /// How many items were drawn that nobody took.
    pub(in crate::bind) fn drawn_items(&self) -> usize {
        self.drawing.as_ref().map_or(0, |d| d.froms.len())
    }

    /// Draws `s` with what was bound of it, and the items since there were `before`.
    pub(in crate::bind) fn draw_select(
        &mut self,
        (targets, groups): (&[super::super::target::Target], &[usize]),
        (distinct, first_of): (bool, Vec<usize>),
        (filter, having): (Option<&Expr>, Option<&Expr>),
        around: &Around<'_>,
        before: usize,
    ) {
        let Some(mut d) = self.drawing.take() else {
            return;
        };
        let scope = self.scope();
        let listed = targets.iter().map(|t| Listed {
            expr: t.expr.clone(),
            name: t.name.clone(),
            junk: t.junk,
        });
        let mut from = d.froms.split_off(before.min(d.froms.len()));
        for l in &around.locks {
            let mut at = Some(l.at);
            from.iter_mut().for_each(|f| strengthen(f, &mut at, *l));
        }
        let select = Select {
            targets: listed.collect(),
            distinct,
            first_of,
            from,
            filter: filter.cloned(),
            groups: groups.to_vec(),
            having: having.cloned(),
            aggs: scope.aggs.clone(),
            calls: scope.windows.calls.clone(),
            windows: scope.windows.bound.clone(),
            keys: scope.windows.keys.clone(),
        };
        d.queries.push(around.over(Body::Select(Box::new(select))));
        self.drawing = Some(d);
    }

    /// Draws a `VALUES` as `transformValuesClause` makes it: a query of its rows.
    pub(in crate::bind) fn draw_values(
        &mut self,
        rows: Option<Vec<Vec<Expr>>>,
        output: &[OutputColumn],
        around: &Around<'_>,
    ) {
        let (Some(d), Some(rows)) = (&mut self.drawing, rows) else {
            return;
        };
        let column = |c: &OutputColumn| Column {
            id: Some(c.id),
            name: Some(c.name.clone()),
            known: true,
            given: None,
        };
        let listed = |c: &OutputColumn| Listed {
            expr: Expr::Col { id: c.id, ty: c.ty },
            name: c.name.clone(),
            junk: false,
        };
        let item = Item {
            lateral: false,
            what: What::Values(rows),
            alias: None,
            names_columns: false,
            name: "*VALUES*".into(),
            cols: output.iter().map(column).collect(),
        };
        let select = Select {
            targets: output.iter().map(listed).collect(),
            from: vec![From::Item(Box::new(item))],
            ..Select::default()
        };
        d.queries.push(around.over(Body::Select(Box::new(select))));
    }

    /// The query drawn last is a side of a set operation.
    pub(in crate::bind) fn draw_side(&mut self) {
        if let Some(d) = &mut self.drawing {
            d.sides
                .extend(d.queries.pop().map(|q| Side::Query(Box::new(q))));
        }
    }

    /// The two sides drawn last are those of `s`.
    pub(in crate::bind) fn draw_both(&mut self, s: &SelectStmt) {
        if let Some(d) = &mut self.drawing
            && let (Some(right), Some(left)) = (d.sides.pop(), d.sides.pop())
        {
            d.sides.push(Side::Both {
                op: SetOperation::try_from(s.op).unwrap_or(SetOperation::SetopUnion),
                all: s.all,
                left: Box::new(left),
                right: Box::new(right),
            });
        }
    }

    /// The literal that is column `k` of a side of the two drawn last, the right one or the left one,
    /// has become `e`.
    pub(in crate::bind) fn draw_bare(&mut self, right_side: bool, k: usize, e: &Expr) {
        let Some(Side::Both { left, right, .. }) =
            self.drawing.as_mut().and_then(|d| d.sides.last_mut())
        else {
            return;
        };
        let side = if right_side { right } else { left };
        if let Side::Query(q) = &mut **side
            && let Body::Select(s) = &mut q.body
            && let Some(t) = s.targets.iter_mut().filter(|t| !t.junk).nth(k)
        {
            t.expr = e.clone();
        }
    }

    /// The side drawn last is a query, sorted by `keys` that are columns of its `output`.
    pub(in crate::bind) fn draw_set(
        &mut self,
        keys: &[SortKey],
        output: &[OutputColumn],
        offset: Option<&Expr>,
        limit: Option<&Expr>,
    ) {
        let Some(d) = &mut self.drawing else {
            return;
        };
        let place = |k: &SortKey| match k.expr {
            Expr::Col { id, .. } => output.iter().position(|c| c.id == id),
            _ => None,
        };
        let by = |k: &SortKey| Some((place(k)?, k.descending, k.nulls_first, 0));
        let order: Vec<_> = keys.iter().filter_map(by).collect();
        if let Some(side) = d.sides.pop() {
            let around = Around {
                order: &order,
                offset,
                limit,
                locks: Vec::new(),
            };
            d.queries.push(around.over(Body::Set(Box::new(side))));
        }
    }

    /// The query drawn last has the `WITH` that the current scope read.
    pub(in crate::bind) fn draw_over(&mut self, s: &SelectStmt) {
        let with = std::mem::take(&mut self.scope().drawn);
        if let Some(q) = self.drawing.as_mut().and_then(|d| d.queries.last_mut())
            && let Some(clause) = &s.with_clause
        {
            q.with = with;
            q.recursive = clause.recursive;
        }
    }

    /// The query drawn last is that of `c`, in a `WITH` of the current scope.
    pub(in crate::bind) fn draw_with(&mut self, c: &pg_query::protobuf::CommonTableExpr) {
        let query = self.drawing.as_mut().and_then(|d| d.queries.pop());
        if let Some(query) = query {
            self.scope().drawn.push(With {
                name: c.ctename.clone(),
                columns: { c.aliascolnames.iter() }
                    .filter_map(string)
                    .map(str::to_string)
                    .collect(),
                materialized: CteMaterialize::try_from(c.ctematerialized)
                    .unwrap_or(CteMaterialize::Default),
                query,
            });
        }
    }

    /// Draws `table` as `r` names it; its columns have `ids`, and those that the query knows of are
    /// `seen`.
    pub(in crate::bind) fn draw_table(
        &mut self,
        r: &RangeVar,
        table: &TableDef,
        ids: &[ColId],
        seen: impl Fn(usize) -> bool,
    ) {
        if self.drawing.is_none() {
            return;
        }
        let today = self.catalog.table_by_id(table.id);
        let today = today.as_deref().unwrap_or(table);
        let mut names = given(r.alias.as_ref()).into_iter();
        let column = |(i, c): (usize, &crate::catalog::ColumnDef)| {
            let given = seen(i).then(|| names.next()).flatten();
            Column {
                id: ids.get(i).copied().filter(|_| seen(i) && !c.is_hidden()),
                name: (!c.is_hidden()).then(|| c.name.to_string()),
                known: seen(i),
                given,
            }
        };
        let cols = today.columns.iter().enumerate().map(column).collect();
        let (schema, name) = (today.schema.clone(), today.name.clone());
        self.draw_relation(r, (schema, name), cols);
    }

    /// The same of view `id`, or of a sequence, that `item` stands for.
    pub(in crate::bind) fn draw_named(&mut self, r: &RangeVar, id: u32, item: &Reached) {
        if self.drawing.is_none() {
            return;
        }
        let given = given(r.alias.as_ref());
        let view = self.catalog.view_by_id(id);
        let today = |i: usize| match &view {
            Some(v) if !v.columns.is_empty() => v.columns.get(i).map(|c| c.name.to_string()),
            // Those have the names that they always had.
            _ => item.cols.get(i).map(|c| c.name.to_string()),
        };
        let columns = view.as_ref().map_or(0, |v| v.columns.len());
        let column = |i: usize| Column {
            id: item.cols.get(i).map(|c| c.id),
            name: today(i),
            known: i < item.cols.len(),
            given: given.get(i).cloned(),
        };
        let cols = (0..columns.max(item.cols.len())).map(column).collect();
        let named = self.catalog.name_of(id).unwrap_or_else(|| {
            let (schema, name) = (item.table_schema.clone(), item.table.clone());
            (schema.unwrap_or_default(), name.unwrap_or_default())
        });
        self.draw_relation(r, named, cols);
    }

    fn draw_relation(&mut self, r: &RangeVar, (schema, name): (String, String), cols: Vec<Column>) {
        let what = What::Relation {
            schema,
            name: name.clone(),
            only: !r.inh,
        };
        self.draw_item(what, r.alias.as_ref(), name, cols);
    }

    fn draw_item(&mut self, what: What, alias: Option<&Alias>, name: String, cols: Vec<Column>) {
        if let Some(d) = &mut self.drawing {
            d.froms.push(From::Item(Box::new(Item {
                what,
                lateral: false,
                alias: alias.map(|a| a.aliasname.clone()),
                names_columns: alias.is_some_and(|a| !a.colnames.is_empty()),
                name,
                cols,
            })));
        }
    }

    /// Draws what is reached as `item`: the query drawn last, or else the one of a `WITH` that is called
    /// so.
    pub(in crate::bind) fn draw_derived(
        &mut self,
        alias: Option<&Alias>,
        item: &Reached,
        with: Option<&str>,
    ) {
        let Some(d) = &mut self.drawing else {
            return;
        };
        let what = match with {
            Some(name) => What::With(name.to_string()),
            None => What::Query(Box::new(d.queries.pop().unwrap_or_default())),
        };
        let name = with.unwrap_or("unnamed_subquery").to_string();
        self.draw_item(what, alias, name, reached(item));
    }

    /// The item drawn last is `LATERAL`.
    pub(in crate::bind) fn draw_lateral(&mut self) {
        if let Some(d) = &mut self.drawing
            && let Some(From::Item(item)) = d.froms.last_mut()
        {
            item.lateral = true;
        }
    }

    /// Notes `e`, a call in `FROM`.
    pub(in crate::bind) fn draw_call(&mut self, e: &Expr) {
        if let Some(d) = &mut self.drawing {
            d.calls.push(e.clone());
        }
    }

    /// How many calls were noted that nobody took.
    pub(in crate::bind) fn drawn_calls(&self) -> usize {
        self.drawing.as_ref().map_or(0, |d| d.calls.len())
    }

    /// Draws the calls noted since there were `before`; `columns` are those that the query defines for
    /// each.
    pub(in crate::bind) fn draw_functions(
        &mut self,
        f: &pg_query::protobuf::RangeFunction,
        item: &Reached,
        before: usize,
        columns: Vec<Vec<(String, SqlType)>>,
    ) {
        let Some(d) = &mut self.drawing else {
            return;
        };
        let calls = d.calls.split_off(before.min(d.calls.len()));
        let mut read = Vec::new();
        calls.iter().for_each(|e| e.columns(&mut read));
        let calls = calls.into_iter().zip(columns);
        let what = What::Functions {
            calls: calls
                .map(|(expr, columns)| Call { expr, columns })
                .collect(),
            ordinality: f.ordinality,
        };
        let name = item.name.clone().unwrap_or_default();
        self.draw_item(what, f.alias.as_ref(), name, reached(item));
        let before = |i: &Reached| i.cols.iter().any(|c| read.contains(&c.id));
        if f.lateral || self.scope().items.iter().any(before) {
            self.draw_lateral();
        }
    }

    /// The two items drawn last are the sides of `j`.
    pub(in crate::bind) fn draw_join(
        &mut self,
        j: &JoinExpr,
        kind: JoinKind,
        using: Vec<Merged>,
        on: Option<&Expr>,
    ) {
        let merged = !using.is_empty();
        if let Some(d) = &mut self.drawing
            && let (Some(right), Some(left)) = (d.froms.pop(), d.froms.pop())
        {
            let alias = |a: &Alias| (a.aliasname.clone(), given(Some(a)));
            d.froms.push(From::Join(Box::new(Join {
                kind,
                left,
                right,
                using,
                using_alias: j.join_using_alias.as_ref().map(|a| a.aliasname.clone()),
                on: on.filter(|_| !merged).cloned(),
                alias: j.alias.as_ref().map(alias),
            })));
        }
    }

    /// The query drawn last is in an expression: gives what stands for `rel` there, which is read for
    /// its number and the columns of other queries that it needs.
    pub(in crate::bind) fn draw_sublink(&mut self, rel: Rel, ty: SqlType, array: bool) -> Rel {
        let Some(d) = &mut self.drawing else {
            return rel;
        };
        let Some(query) = d.queries.pop() else {
            return rel;
        };
        d.sublinks.push(Sublink {
            query,
            array,
            compared: None,
        });
        let mut read = Vec::new();
        rel.free_columns(&mut read);
        let column = |id| Expr::Col { id, ty };
        Rel::Values {
            rows: vec![read.into_iter().map(column).collect()],
            cols: vec![(d.sublinks.len() as ColId - 1, ty)],
        }
    }

    /// Notes by what operator the rows of `rel` are compared, and whether `all` are. False if nothing is
    /// drawn.
    pub(in crate::bind) fn draw_compared(&mut self, rel: &Rel, op: &str, all: bool) -> bool {
        let Some(d) = &mut self.drawing else {
            return false;
        };
        if let Rel::Values { cols, .. } = rel
            && let Some(sublink) = cols.first().and_then(|c| d.sublinks.get_mut(c.0 as usize))
        {
            sublink.compared = Some((op.to_string(), all));
        }
        true
    }
}

/// The columns of `item`, by the names that they are reached by.
fn reached(item: &Reached) -> Vec<Column> {
    let column = |c: &super::super::ScopeCol| Column {
        known: true,
        id: Some(c.id),
        name: Some(c.name.to_string()),
        given: None,
    };
    item.cols.iter().map(column).collect()
}
