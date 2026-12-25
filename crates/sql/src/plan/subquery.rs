//! Subqueries, taken out of the expressions and relations that hold them. A test of one in a `WHERE`
//! becomes a semi or an anti join where it can (`super::semi`), and one in `FROM` that reads what is
//! on its left a join (`super::lateral`). Of the others, one that reads nothing around it becomes an
//! init value, computed once (Postgres's `InitPlan`), and one that does an init value that runs for
//! each row that asks (its `SubPlan`), over init values that are what it reads.

use pscale_exec::plan::Gives;

use super::inits::Init;
use super::{lateral, members, semi};
use crate::bind::Statement;
use crate::ir::{BoolTest, ColId, Common, Expr, Rel, SubqueryKind, Value};
use crate::types::{self, Oid, SqlType};

/// Where hoisted subqueries go: the inits, and the next unused column id.
pub(crate) struct Inits {
    pub all: Vec<Init>,
    pub next_col: ColId,
    /// Which init each query of a `WITH` met so far is.
    with: std::collections::BTreeMap<u32, usize>,
}

impl Inits {
    pub fn new(next_col: ColId) -> Self {
        let (all, with) = Default::default();
        Inits {
            all,
            next_col,
            with,
        }
    }

    pub(super) fn push(&mut self, init: Init) -> usize {
        self.all.push(init);
        self.all.len() - 1
    }

    /// Makes `rows` an init, and gives the number that a `Common` which is hoisted later reads it by.
    pub(super) fn rows(&mut self, rows: Rel) -> u32 {
        let at = self.push(Init::Rows(rows));
        // Those of a `WITH` count from 0.
        let id = u32::MAX - at as u32;
        self.with.insert(id, at);
        id
    }

    pub(super) fn new_col(&mut self) -> ColId {
        self.next_col += 1;
        self.next_col - 1
    }
}

/// Makes the queries of a `WITH`, taken out of `rel`, inits.
pub(super) fn hoist_with(rel: &mut Rel, init: &mut Inits) {
    let Rel::With {
        queries,
        defs,
        input,
    } = std::mem::replace(rel, crate::bind::one_row())
    else {
        return;
    };
    let mut defs = defs.into_iter();
    for (id, work) in queries {
        let mut def = || {
            let mut r = defs.next()?;
            hoist_rel(&mut r, init);
            Some(r)
        };
        let Some(start) = def() else { continue };
        let at = match work {
            None => init.push(Init::Rows(start)),
            Some((work, distinct)) => {
                let Some(mut step) = defs.next() else {
                    continue;
                };
                // Under numbers of its own: nothing but the step's references reads them.
                let cols = start
                    .output()
                    .into_iter()
                    .map(|(_, ty)| (init.new_col(), ty));
                let cols = cols.collect();
                let work_at = init.push(Init::Work(cols));
                init.with.insert(work, work_at);
                hoist_rel(&mut step, init);
                init.push(Init::Recursion {
                    start,
                    step,
                    distinct,
                    work: work_at,
                })
            }
        };
        init.with.insert(id, at);
    }
    *rel = *input;
}

/// Takes the subqueries out of `rel`. What one reads of the row around it goes to the inits before
/// the subqueries within it, and it after them: an init value reads only earlier ones.
pub(super) fn hoist_rel(rel: &mut Rel, init: &mut Inits) {
    while matches!(rel, Rel::With { .. }) {
        hoist_with(rel, init);
    }
    if let Rel::Common(c) = rel {
        let at = init.with.get(&c.id).copied().unwrap_or(usize::MAX);
        if let Some(Init::Work(cols)) = init.all.get(at) {
            c.from = cols.iter().map(|(id, _)| *id).collect();
        }
        c.id = u32::try_from(at).unwrap_or(u32::MAX);
        return;
    }
    if matches!(rel, Rel::Filter { pred, .. } if semi::holds_subquery(pred)) {
        let mut taken = std::mem::replace(rel, crate::bind::one_row());
        if let Rel::Filter { pred, .. } = &mut taken {
            lock_once(pred, init);
        }
        *rel = semi::joins(taken);
    }
    lateral::hoist(rel, init);
    rel.each_expr_mut(|e| hoist_expr(e, init));
    for i in rel.inputs_mut() {
        hoist_rel(i, init);
    }
    if let Rel::LockRows { input, .. } = rel {
        super::locks::share(input, init);
    }
}

/// Makes what locks rows in the subqueries of `e` inits of rows, but for those that run at most once
/// as they are: the query is then asked of the rows that were locked, however often.
fn lock_once(e: &mut Expr, init: &mut Inits) {
    if let Expr::Subquery { kind, rel, .. } = e {
        let mut free = Vec::new();
        rel.free_columns(&mut free);
        if !free.is_empty() || matches!(kind, SubqueryKind::Any { .. }) {
            super::locks::once(rel, init);
        }
    }
    e.children_mut()
        .into_iter()
        .for_each(|c| lock_once(c, init));
}

fn hoist_expr(e: &mut Expr, init: &mut Inits) {
    lock_once(e, init);
    hoist_within(e, init);
}

fn hoist_within(e: &mut Expr, init: &mut Inits) {
    for c in e.children_mut() {
        hoist_within(c, init);
    }
    if matches!(e, Expr::Subquery { .. }) {
        let taken = std::mem::replace(
            e,
            Expr::Init {
                index: 0,
                ty: e.ty(),
            },
        );
        *e = value(taken, init);
    }
}

/// Hoists the subqueries of the condition `pred` over `input` that do not become joins.
pub(super) fn hoist_values(pred: &mut Expr, input: &Rel, init: &mut Inits) {
    let mut all = Vec::new();
    let taken = std::mem::replace(pred, Expr::And(Vec::new()));
    semi::conjuncts(taken, &mut all);
    for c in &mut all {
        lock_once(c, init);
        if !semi::is_join(c, input) {
            hoist_expr(c, init);
        }
    }
    if let Some(all) = semi::and(all) {
        *pred = all;
    }
}

/// Hoists the scalar subqueries of every relation and expression of `stmt`.
pub(crate) fn hoist(stmt: &mut Statement, init: &mut Inits) {
    let (rel, exprs): (&mut Rel, Vec<&mut Expr>) = match stmt {
        Statement::Select { rel, .. } => (rel, Vec::new()),
        Statement::Insert {
            source, returning, ..
        }
        | Statement::Delete {
            source, returning, ..
        } => (source, returning.iter_mut().map(|(_, e)| e).collect()),
        Statement::Update {
            source,
            assignments,
            returning,
            ..
        } => (
            source,
            assignments
                .iter_mut()
                .map(|(_, e)| e)
                .chain(returning.iter_mut().map(|(_, e)| e))
                .collect(),
        ),
    };
    hoist_rel(rel, init);
    for e in exprs {
        hoist_expr(e, init);
    }
    if let Some(update) = super::do_update(stmt) {
        hoist(update, init);
    }
}

/// Calls `f` on every column that `rel` reads, its subqueries' too.
fn each_col(rel: &mut Rel, f: &mut dyn FnMut(&mut Expr)) {
    rel.each_expr_mut(|e| each_col_in(e, f));
    rel.inputs_mut().for_each(|r| each_col(r, f));
}

fn each_col_in(e: &mut Expr, f: &mut dyn FnMut(&mut Expr)) {
    if let Expr::Subquery { rel, .. } = e {
        each_col(rel, f);
    }
    e.children_mut().into_iter().for_each(|c| each_col_in(c, f));
    if matches!(e, Expr::Col { .. }) {
        f(e);
    }
}

/// What `rel` reads of the row around it: puts an init value in the place of each such column.
pub(super) fn outer(rel: &mut Rel, init: &mut Inits) -> Vec<Expr> {
    let mut free = Vec::new();
    rel.free_columns(&mut free);
    let mut asked: Vec<Expr> = Vec::new();
    if free.is_empty() {
        return asked;
    }
    let first = init.all.len();
    each_col(rel, &mut |e| {
        let Expr::Col { id, ty } = *e else { return };
        if !free.contains(&id) {
            return;
        }
        let is = |x: &Expr| matches!(x, Expr::Col { id: of, .. } if *of == id);
        let at = asked.iter().position(is).unwrap_or(asked.len());
        if at == asked.len() {
            asked.push(e.clone());
        }
        let index = first + at;
        *e = Expr::Init { index, ty };
    });
    let slots = asked.iter().map(|e| Init::Outer(e.ty()));
    init.all.extend(slots);
    asked
}

/// The rows of `rel` as far as `EXISTS` looks: whether there is one (`simplify_EXISTS_query`).
fn first_of(mut rel: Rel) -> Rel {
    loop {
        rel = match rel {
            Rel::Project { input, .. } | Rel::Sort { input, .. } | Rel::First { input, .. } => {
                *input
            }
            Rel::Limit {
                input,
                limit:
                    Some(Expr::Const {
                        value: Value::Int(1..),
                        ..
                    }),
                offset: None,
            } => *input,
            other => {
                return Rel::Limit {
                    input: Box::new(other),
                    limit: Some(constant(Value::Int(1), types::INT8)),
                    offset: None,
                };
            }
        };
    }
}

pub(super) fn constant(value: Value, ty: Oid) -> Expr {
    Expr::Const {
        value,
        ty: SqlType::new(ty),
        slot: None,
    }
}

/// `e`, a subquery whose tested values have none, as what gives its value.
fn value(e: Expr, init: &mut Inits) -> Expr {
    let Expr::Subquery { kind, rel, ty, .. } = e else {
        return e;
    };
    let mut rel = match kind {
        SubqueryKind::Exists => first_of(*rel),
        _ => *rel,
    };
    // The values go before what it reads.
    let known = match kind {
        SubqueryKind::Exists => {
            let found = members::by_value(&rel, init);
            found.map(|(key, values)| (key, set(values, init)))
        }
        _ => None,
    };
    let first = init.all.len();
    let mut asked = outer(&mut rel, init);
    let gives = match kind {
        SubqueryKind::Any { args, ops, not } => {
            return any(rel, (asked, first), (args, &ops, not), init);
        }
        SubqueryKind::Exists => Gives::Exists,
        SubqueryKind::Scalar => Gives::One,
    };
    let is_exists = gives == Gives::Exists;
    if !asked.is_empty() {
        let known = known.map(|(key, set)| {
            init.push(Init::Outer(key.ty()));
            asked.push(key);
            set
        });
        hoist_rel(&mut rel, init);
        let outer = asked.len();
        let index = init.push(Init::Subplan {
            first,
            outer,
            rel,
            gives,
            known,
        });
        return Expr::Subplan {
            index,
            args: asked,
            ty,
        };
    }
    if is_exists {
        // `true` from the first row, if any: null when there is none, so `IS TRUE`.
        rel = Rel::Project {
            input: Box::new(rel),
            exprs: vec![(init.new_col(), constant(Value::Bool(true), types::BOOL))],
        };
    }
    hoist_rel(&mut rel, init);
    let index = init.push(Init::Value(rel));
    let value = Expr::Init { index, ty };
    match is_exists {
        true => Expr::BoolTest {
            arg: Box::new(value),
            test: BoolTest::IsTrue,
        },
        false => value,
    }
}

/// The one column of `rel` as values to look others up in.
fn set(mut rel: Rel, init: &mut Inits) -> usize {
    hoist_rel(&mut rel, init);
    init.push(Init::Set(rel))
}

/// `args op ANY (rel)` as a value.
fn any(
    mut rel: Rel,
    (mut asked, mut first): (Vec<Expr>, usize),
    (args, ops, not): (Vec<Expr>, &[Oid], bool),
    init: &mut Inits,
) -> Expr {
    let ty = SqlType::new(types::BOOL);
    let slot = |arg: Expr, asked: &mut Vec<Expr>, init: &mut Inits| {
        let ty = arg.ty();
        asked.push(arg);
        let index = init.push(Init::Outer(ty));
        Expr::Init { index, ty }
    };
    let alone = asked.is_empty();
    if alone {
        if let ([arg], [op], false) = (&args[..], ops, not)
            && let Some(key) = members::equal(*op, arg, &mut rel, init)
        {
            let (index, args) = (set(rel, init), vec![key]);
            return Expr::Subplan { index, args, ty };
        }
        hoist_rel(&mut rel, init);
        // Its rows are kept.
        let from = rel.output();
        let cols = from.iter().map(|(_, ty)| (init.new_col(), *ty)).collect();
        rel = Rel::Common(Common {
            id: init.push(Init::Rows(rel)) as u32,
            cols,
            from: from.into_iter().map(|(id, _)| id).collect(),
            rows: 0.0,
        });
        first = init.all.len();
    }
    // The slots of what is asked have to be beside one another.
    let tested = args.into_iter().map(|a| slot(a, &mut asked, init));
    let test = semi::test(tested.collect(), &rel.output(), ops, not);
    if !alone {
        hoist_rel(&mut rel, init);
    }
    let rel = Rel::Project {
        exprs: vec![(init.new_col(), test)],
        input: Box::new(rel),
    };
    let index = init.push(Init::Subplan {
        first,
        outer: asked.len(),
        rel,
        gives: Gives::Any,
        known: None,
    });
    Expr::Subplan {
        index,
        args: asked,
        ty,
    }
}
