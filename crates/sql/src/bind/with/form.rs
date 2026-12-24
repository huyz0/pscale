//! The references between the queries of a `WITH RECURSIVE`, and the form a recursive one has to
//! have: `makeDependencyGraph` and `checkWellFormedRecursion`.

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{CommonTableExpr, JoinType, Node, RangeVar, SelectStmt, SetOperation};

use crate::bind::{Binder, MAX_DEPTH, inner, location};
use crate::error::{SqlError, SqlResult, SqlState};

/// Where a query must not refer to itself.
#[derive(Clone, Copy, PartialEq)]
enum Within {
    Fine,
    Start,
    Subquery,
    OuterJoin,
    Intersect,
    Except,
}

impl Within {
    fn what(self) -> &'static str {
        match self {
            Within::Fine => "it",
            Within::Start => "its non-recursive term",
            Within::Subquery => "a subquery",
            Within::OuterJoin => "an outer join",
            Within::Intersect => "INTERSECT",
            Within::Except => "EXCEPT",
        }
    }
}

type Named<'n> = &'n CommonTableExpr;
type Found<'f, 'n> = &'f mut dyn FnMut(&'n RangeVar, Within) -> SqlResult<()>;

/// A walk over a statement as it was parsed, which tells of each table name that no `WITH`
/// inside the statement gives a meaning to.
struct Walk<'f, 'n> {
    /// The names that the `WITH`s around the place give, innermost last.
    given: Vec<Vec<&'n str>>,
    within: Within,
    depth: u32,
    found: Found<'f, 'n>,
}

impl<'n> Walk<'_, 'n> {
    fn table(&mut self, r: &'n RangeVar) -> SqlResult<()> {
        let given = || self.given.iter().flatten().any(|n| *n == r.relname);
        if !r.schemaname.is_empty() || given() {
            return Ok(());
        }
        (self.found)(r, self.within)
    }

    fn all(&mut self, list: &'n [Node]) -> SqlResult<()> {
        list.iter().try_for_each(|n| self.node(n))
    }

    fn some(&mut self, n: &'n Option<Box<Node>>) -> SqlResult<()> {
        n.as_deref().map_or(Ok(()), |n| self.node(n))
    }

    /// The same within `place`, unless it is within another already.
    fn some_within(&mut self, place: Within, n: &'n Option<Box<Node>>) -> SqlResult<()> {
        let saved = self.within;
        if saved == Within::Fine {
            self.within = place;
        }
        self.some(n)?;
        self.within = saved;
        Ok(())
    }

    fn window(&mut self, w: &'n pg_query::protobuf::WindowDef) -> SqlResult<()> {
        self.all(&w.partition_clause)?;
        self.all(&w.order_clause)?;
        self.some(&w.start_offset)?;
        self.some(&w.end_offset)
    }

    /// `rest` with the names that `with` gives.
    fn with(
        &mut self,
        with: &'n Option<pg_query::protobuf::WithClause>,
        rest: impl FnOnce(&mut Self) -> SqlResult<()>,
    ) -> SqlResult<()> {
        let Some(with) = with else {
            return rest(self);
        };
        let all = || with.ctes.iter().filter_map(named);
        let first = match with.recursive {
            true => all().map(|c| &*c.ctename).collect(),
            false => Vec::new(),
        };
        self.given.push(first);
        for c in all() {
            self.some(&c.ctequery)?;
            if !with.recursive
                && let Some(last) = self.given.last_mut()
            {
                last.push(&c.ctename);
            }
        }
        rest(self)?;
        self.given.pop();
        Ok(())
    }

    fn select(&mut self, s: &'n SelectStmt) -> SqlResult<()> {
        self.deeper(|w| w.with(&s.with_clause, |w| w.select_itself(s)))
    }

    fn deeper(&mut self, walk: impl FnOnce(&mut Self) -> SqlResult<()>) -> SqlResult<()> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(SqlError::stack_depth());
        }
        walk(self)?;
        self.depth -= 1;
        Ok(())
    }

    /// `checkWellFormedSelectStmt`.
    fn select_itself(&mut self, s: &'n SelectStmt) -> SqlResult<()> {
        let saved = self.within;
        self.all(&s.distinct_clause)?;
        self.all(&s.target_list)?;
        self.all(&s.from_clause)?;
        self.some(&s.where_clause)?;
        self.all(&s.group_clause)?;
        self.some(&s.having_clause)?;
        self.all(&s.window_clause)?;
        self.all(&s.values_lists)?;
        let op = SetOperation::try_from(s.op).unwrap_or(SetOperation::SetopNone);
        let (left, right) = match op {
            _ if saved != Within::Fine => (saved, saved),
            SetOperation::SetopIntersect if s.all => (Within::Intersect, Within::Intersect),
            SetOperation::SetopExcept if s.all => (Within::Except, Within::Except),
            SetOperation::SetopExcept => (Within::Fine, Within::Except),
            _ => (Within::Fine, Within::Fine),
        };
        let sides = |w: &mut Self| -> SqlResult<()> {
            for (side, within) in [(&s.larg, left), (&s.rarg, right)] {
                w.within = within;
                side.as_deref().map_or(Ok(()), |s| w.select(s))?;
            }
            w.within = saved;
            Ok(())
        };
        let first = matches!(op, SetOperation::SetopIntersect | SetOperation::SetopExcept)
            && saved == Within::Fine;
        if first {
            sides(self)?;
        }
        self.all(&s.sort_clause)?;
        self.some(&s.limit_offset)?;
        self.some(&s.limit_count)?;
        self.all(&s.locking_clause)?;
        if !first {
            sides(self)?;
        }
        Ok(())
    }

    fn node(&mut self, n: &'n Node) -> SqlResult<()> {
        self.deeper(|w| w.parts(n))
    }

    /// `raw_expression_tree_walker`, for what may hold a query.
    fn parts(&mut self, n: &'n Node) -> SqlResult<()> {
        let Some(n) = inner(n) else {
            return Ok(());
        };
        match n {
            N::RangeVar(r) => self.table(r),
            N::SelectStmt(s) => self.select(s),
            N::InsertStmt(s) => self.with(&s.with_clause, |w| {
                s.relation.iter().try_for_each(|r| w.table(r))?;
                w.all(&s.cols)?;
                w.some(&s.select_stmt)?;
                if let Some(c) = &s.on_conflict_clause {
                    if let Some(i) = &c.infer {
                        w.all(&i.index_elems)?;
                        w.some(&i.where_clause)?;
                    }
                    w.all(&c.target_list)?;
                    w.some(&c.where_clause)?;
                }
                w.all(&s.returning_list)
            }),
            N::DeleteStmt(s) => self.with(&s.with_clause, |w| {
                s.relation.iter().try_for_each(|r| w.table(r))?;
                w.all(&s.using_clause)?;
                w.some(&s.where_clause)?;
                w.all(&s.returning_list)
            }),
            N::UpdateStmt(s) => self.with(&s.with_clause, |w| {
                s.relation.iter().try_for_each(|r| w.table(r))?;
                w.all(&s.target_list)?;
                w.some(&s.where_clause)?;
                w.all(&s.from_clause)?;
                w.all(&s.returning_list)
            }),
            N::MergeStmt(s) => self.with(&s.with_clause, |w| {
                s.relation.iter().try_for_each(|r| w.table(r))?;
                w.some(&s.source_relation)?;
                w.some(&s.join_condition)?;
                w.all(&s.merge_when_clauses)?;
                w.all(&s.returning_list)
            }),
            N::MergeWhenClause(c) => {
                self.some(&c.condition)?;
                self.all(&c.target_list)?;
                self.all(&c.values)
            }
            N::JoinExpr(j) => {
                let kind = JoinType::try_from(j.jointype).unwrap_or(JoinType::JoinInner);
                let outer = |yes| if yes { Within::OuterJoin } else { Within::Fine };
                let (left, right) = match kind {
                    JoinType::JoinLeft => (false, true),
                    JoinType::JoinRight => (true, false),
                    JoinType::JoinFull => (true, true),
                    _ => (false, false),
                };
                self.some_within(outer(left), &j.larg)?;
                self.some_within(outer(right), &j.rarg)?;
                self.some(&j.quals)
            }
            N::SubLink(s) => {
                let saved = std::mem::replace(&mut self.within, Within::Subquery);
                self.some(&s.subselect)?;
                self.within = saved;
                self.some(&s.testexpr)
            }
            N::RangeSubselect(s) => self.some(&s.subquery),
            N::RangeFunction(f) => self.all(&f.functions),
            N::RangeTableSample(s) => {
                self.some(&s.relation)?;
                self.all(&s.args)?;
                self.some(&s.repeatable)
            }
            N::List(l) => self.all(&l.items),
            N::ResTarget(t) => {
                self.all(&t.indirection)?;
                self.some(&t.val)
            }
            N::MultiAssignRef(m) => self.some(&m.source),
            N::AExpr(e) => {
                self.some(&e.lexpr)?;
                self.some(&e.rexpr)
            }
            N::BoolExpr(e) => self.all(&e.args),
            N::FuncCall(f) => {
                self.all(&f.args)?;
                self.all(&f.agg_order)?;
                self.some(&f.agg_filter)?;
                f.over.as_deref().map_or(Ok(()), |w| self.window(w))
            }
            N::WindowDef(w) => self.window(w),
            N::NamedArgExpr(a) => self.some(&a.arg),
            N::TypeCast(c) => self.some(&c.arg),
            N::CollateClause(c) => self.some(&c.arg),
            N::AArrayExpr(a) => self.all(&a.elements),
            N::AIndices(i) => {
                self.some(&i.lidx)?;
                self.some(&i.uidx)
            }
            N::AIndirection(i) => {
                self.some(&i.arg)?;
                self.all(&i.indirection)
            }
            N::CaseExpr(c) => {
                self.some(&c.arg)?;
                self.all(&c.args)?;
                self.some(&c.defresult)
            }
            N::CaseWhen(w) => {
                self.some(&w.expr)?;
                self.some(&w.result)
            }
            N::CoalesceExpr(e) => self.all(&e.args),
            N::MinMaxExpr(e) => self.all(&e.args),
            N::RowExpr(e) => self.all(&e.args),
            N::GroupingSet(g) => self.all(&g.content),
            N::GroupingFunc(g) => self.all(&g.args),
            N::NullTest(t) => self.some(&t.arg),
            N::BooleanTest(t) => self.some(&t.arg),
            N::SortBy(s) => self.some(&s.node),
            N::LockingClause(l) => self.all(&l.locked_rels),
            _ => Ok(()),
        }
    }
}

pub(super) fn named(n: &Node) -> Option<&CommonTableExpr> {
    match inner(n) {
        Some(N::CommonTableExpr(c)) => Some(c),
        _ => None,
    }
}

fn walk<'n>(
    within: Within,
    found: Found<'_, 'n>,
    over: impl FnOnce(&mut Walk<'_, 'n>) -> SqlResult<()>,
) -> SqlResult<()> {
    let given = Vec::new();
    over(&mut Walk {
        given,
        within,
        depth: 0,
        found,
    })
}

impl Binder<'_> {
    /// The queries in an order in which each reads only earlier ones, and itself if it is
    /// recursive, which is told beside it.
    pub(super) fn with_order<'n>(&self, all: &[Named<'n>]) -> SqlResult<Vec<(Named<'n>, bool)>> {
        let mut left = Vec::with_capacity(all.len());
        for (i, c) in all.iter().enumerate() {
            let (mut reads, mut itself) = (Vec::new(), false);
            let found = &mut |r: &'n RangeVar, _| {
                match all.iter().position(|c| c.ctename == r.relname) {
                    Some(at) if at == i => itself = true,
                    Some(at) => reads.push(at),
                    None => {}
                }
                Ok(())
            };
            walk(Within::Fine, found, |w| w.some(&c.ctequery))?;
            left.push((i, itself, reads));
        }
        // `TopologicalSort`.
        let mut out = Vec::with_capacity(all.len());
        for at in 0..left.len() {
            let free = (at..left.len()).find(|j| left[*j].2.is_empty());
            let Some(free) = free else {
                return Err(self.err_at(
                    SqlState::FEATURE_NOT_SUPPORTED,
                    "mutual recursion between WITH items is not implemented",
                    all[left[at].0].location,
                ));
            };
            left.swap(at, free);
            let (i, itself, _) = left[at];
            left[at + 1..]
                .iter_mut()
                .for_each(|l| l.2.retain(|r| *r != i));
            out.push((all[i], itself));
        }
        for (c, _) in out.iter().filter(|(_, itself)| *itself) {
            self.well_formed(c)?;
        }
        Ok(out)
    }

    /// `checkWellFormedRecursion` for one recursive query.
    fn well_formed(&self, c: Named<'_>) -> SqlResult<()> {
        let name = &c.ctename;
        let wrong = |what: String, at| Err(self.err_at(SqlState::INVALID_RECURSION, what, at));
        let Some(N::SelectStmt(s)) = c.ctequery.as_deref().and_then(inner) else {
            let what =
                format!("recursive query \"{name}\" must not contain data-modifying statements");
            return wrong(what, c.location);
        };
        if s.op != SetOperation::SetopUnion as i32 {
            let what = format!(
                "recursive query \"{name}\" does not have the form non-recursive-term UNION [ALL] recursive-term"
            );
            return wrong(what, c.location);
        }
        let mut times = 0;
        let mut found = |r: &RangeVar, within: Within| {
            if r.relname != *name {
                return Ok(());
            }
            if within != Within::Fine {
                let within = within.what();
                let what = format!(
                    "recursive reference to query \"{name}\" must not appear within {within}"
                );
                return wrong(what, r.location);
            }
            times += 1;
            if times > 1 {
                let what = format!(
                    "recursive reference to query \"{name}\" must not appear more than once"
                );
                return wrong(what, r.location);
            }
            Ok(())
        };
        if let Some(with) = &s.with_clause {
            walk(Within::Subquery, &mut found, |w| {
                let mut each = with.ctes.iter().filter_map(named);
                each.try_for_each(|c| w.some(&c.ctequery))
            })?;
        }
        let lock = s.locking_clause.first();
        for (part, what) in [
            (s.sort_clause.first(), "ORDER BY"),
            (s.limit_offset.as_deref(), "OFFSET"),
            (s.limit_count.as_deref(), "LIMIT"),
            (lock, "FOR UPDATE/SHARE"),
        ] {
            if let Some(n) = part {
                let at = match inner(n) {
                    Some(N::SortBy(k)) => k.node.as_deref().map_or(-1, location),
                    _ => location(n),
                };
                return Err(self.err_at(
                    SqlState::FEATURE_NOT_SUPPORTED,
                    format!("{what} in a recursive query is not implemented"),
                    at,
                ));
            }
        }
        if let Some(l) = s.larg.as_deref() {
            walk(Within::Start, &mut found, |w| w.select(l))?;
        }
        match s.rarg.as_deref() {
            Some(r) => walk(Within::Fine, &mut found, |w| w.select(r)),
            None => Ok(()),
        }
    }
}
