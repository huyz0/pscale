//! Which `WHEN` of a `MERGE` a row falls under, as a number, and values that go by it.

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{CmdType, MergeMatchKind, MergeStmt, MergeWhenClause};
use pscale_exec::plan::Action;

use super::super::inner;
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{ColId, Expr, Form, Value};
use crate::types::{BOOL, INT4, SqlType, TEXT};

/// `=` of two `int4`.
const INT4_EQ: u32 = 96;

/// One `WHEN`.
pub(super) struct When<'n> {
    pub(super) kind: MergeMatchKind,
    /// What it does, and its place among those that do something.
    pub(super) does: Option<(usize, Action)>,
    pub(super) clause: &'n MergeWhenClause,
}

/// The rows of one [`MergeMatchKind`]: for each `WHEN` its condition and its number.
#[derive(Default)]
pub(super) struct Rows(pub(super) Vec<(Option<Expr>, Option<usize>)>);

impl Rows {
    /// The number of the first `WHEN` whose condition holds.
    pub(super) fn number(self) -> Expr {
        let mut otherwise = None;
        let mut whens = Vec::with_capacity(self.0.len());
        for (cond, number) in self.0 {
            match cond {
                Some(cond) => whens.push((cond, numbered(number))),
                // None comes after it.
                None => otherwise = Some(numbered(number)),
            }
        }
        case(whens, otherwise, SqlType::new(INT4))
    }
}

/// The new values that one `WHEN` gives, by column.
pub(super) struct New {
    pub(super) number: usize,
    pub(super) values: Vec<(usize, Expr)>,
}

pub(super) fn numbered(number: Option<usize>) -> Expr {
    Expr::Const {
        value: number.map_or(Value::Null, |n| Value::Int(n as i64)),
        ty: SqlType::new(INT4),
        slot: None,
    }
}

pub(super) fn case(whens: Vec<(Expr, Expr)>, otherwise: Option<Expr>, ty: SqlType) -> Expr {
    match (whens.is_empty(), otherwise) {
        (true, Some(e)) => e,
        (true, None) => Expr::Const {
            value: Value::Null,
            ty,
            slot: None,
        },
        (_, otherwise) => Expr::Case {
            operand: None,
            whens,
            otherwise: otherwise.map(Box::new),
            ty,
            form: Form::Plain,
        },
    }
}

/// Whether the column `action` has one of `numbers`.
pub(super) fn is_one(action: ColId, numbers: &[usize]) -> Expr {
    let mut tests = numbers.iter().map(|n| Expr::Op {
        oid: INT4_EQ,
        args: vec![column(action, SqlType::new(INT4)), numbered(Some(*n))],
        ty: SqlType::new(BOOL),
    });
    match (tests.next(), numbers.len()) {
        (Some(test), 1) => test,
        (first, _) => Expr::Or(first.into_iter().chain(tests).collect()),
    }
}

pub(super) fn is_null(id: ColId, ty: SqlType) -> Expr {
    Expr::IsNull {
        arg: Box::new(column(id, ty)),
        negated: false,
    }
}

pub(super) fn column(id: ColId, ty: SqlType) -> Expr {
    Expr::Col { id, ty }
}

/// The value of a column that is `old`: by the number in `action`, which may be `always` the same, that
/// of one of `news`, if that one sets the column, and else as it was.
pub(super) fn by_number(
    (action, always): (ColId, Option<usize>),
    mut news: Vec<(usize, Option<Expr>)>,
    old: Expr,
) -> Expr {
    if let Some(at) = news.iter().position(|(n, _)| Some(*n) == always) {
        return news.swap_remove(at).1.unwrap_or(old);
    }
    let all = news.iter().all(|(_, e)| e.is_some());
    let mut each: Vec<(Vec<usize>, Expr)> = Vec::new();
    for (number, e) in news {
        let Some(e) = e else { continue };
        match each.iter_mut().find(|(_, of)| *of == e && !e.is_volatile()) {
            Some((numbers, _)) => numbers.push(number),
            None => each.push((vec![number], e)),
        }
    }
    // What cannot fail need not ask, where no row that is written keeps its own.
    if let (true, [(_, Expr::Col { .. } | Expr::Const { .. })]) = (all, &each[..]) {
        return each.remove(0).1;
    }
    let ty = old.ty();
    let whens = each.into_iter().map(|(n, e)| (is_one(action, &n), e));
    case(whens.collect(), Some(old), ty)
}

/// `MERGE_ACTION()` by the number in the column `action`.
pub(super) fn words(action: ColId, actions: &[Action]) -> Expr {
    let of = |what: Action| {
        let is = |n: &usize| actions[*n] == what;
        let numbers: Vec<usize> = (0..actions.len()).filter(is).collect();
        let text = Expr::Const {
            value: Value::Str(what.name().into()),
            ty: SqlType::new(TEXT),
            slot: None,
        };
        (!numbers.is_empty()).then(|| (is_one(action, &numbers), text))
    };
    let all = [Action::Insert, Action::Update, Action::Delete];
    let whens = all.into_iter().filter_map(of).collect();
    case(whens, None, SqlType::new(TEXT))
}

/// The `WHEN`s of `s`.
pub(super) fn whens(s: &MergeStmt) -> SqlResult<Vec<When<'_>>> {
    let mut out: Vec<When<'_>> = Vec::with_capacity(s.merge_when_clauses.len());
    let mut places = 0..;
    for n in &s.merge_when_clauses {
        let Some(N::MergeWhenClause(clause)) = inner(n) else {
            continue;
        };
        let kind = clause.match_kind();
        let ends = |w: &When<'_>| w.kind == kind && w.clause.condition.is_none();
        if out.iter().any(ends) {
            let e = "unreachable WHEN clause specified after unconditional WHEN clause";
            return Err(SqlError::new(SqlState::SYNTAX_ERROR, e));
        }
        let does = match clause.command_type() {
            CmdType::CmdInsert => Some(Action::Insert),
            CmdType::CmdUpdate => Some(Action::Update),
            CmdType::CmdDelete => Some(Action::Delete),
            _ => None,
        };
        out.push(When {
            kind,
            does: does.and_then(|a| Some((places.next()?, a))),
            clause,
        });
    }
    Ok(out)
}
