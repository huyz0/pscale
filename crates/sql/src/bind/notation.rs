//! How a call writes its arguments: by name, or not at all where they have defaults; and the
//! functions that SQL calls without parentheses, such as `CURRENT_DATE`.

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{Node, SqlValueFunction, SqlValueFunctionOp as Op};

use super::{Binder, inner, location};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{Expr, Value};
use crate::pgcat::ProcRow;
use crate::resolve::Ctx;
use crate::types::{DATE, SqlType, TIME, TIMESTAMP, TIMESTAMPTZ, TIMETZ, UNKNOWN};

/// The most digits of a second.
const MOST_DIGITS: i32 = 6;

impl Binder<'_> {
    /// The arguments of a call, and the names of the last of them.
    pub(super) fn call_args<'a>(
        &mut self,
        nodes: &'a [Node],
    ) -> SqlResult<(Vec<Expr>, Vec<&'a str>)> {
        let mut args = Vec::with_capacity(nodes.len());
        for a in nodes {
            args.push(match inner(a) {
                Some(N::NamedArgExpr(n)) => {
                    self.expr(n.arg.as_deref().unwrap_or(&Node::default()))?
                }
                _ => self.expr(a)?,
            });
        }
        let mut names: Vec<&str> = Vec::new();
        for a in nodes {
            match inner(a) {
                Some(N::NamedArgExpr(n)) if names.contains(&n.name.as_str()) => {
                    return Err(self.err_at(
                        SqlState::SYNTAX_ERROR,
                        format!("argument name \"{}\" used more than once", n.name),
                        n.location,
                    ));
                }
                Some(N::NamedArgExpr(n)) => names.push(&n.name),
                _ if !names.is_empty() => {
                    return Err(self.err_at(
                        SqlState::SYNTAX_ERROR,
                        "positional argument cannot follow named argument",
                        location(a),
                    ));
                }
                _ => {}
            }
        }
        Ok((args, names))
    }

    /// `transformSQLValueFunction`: of the time, what the transaction's start is in the session's
    /// zone; of who asks, the function that tells it.
    pub(super) fn value_function(&mut self, f: &SqlValueFunction) -> SqlResult<Expr> {
        let ty = match Op::try_from(f.op) {
            Ok(Op::SvfopCurrentDate) => DATE,
            Ok(Op::SvfopCurrentTime | Op::SvfopCurrentTimeN) => TIMETZ,
            Ok(Op::SvfopCurrentTimestamp | Op::SvfopCurrentTimestampN) => TIMESTAMPTZ,
            Ok(Op::SvfopLocaltime | Op::SvfopLocaltimeN) => TIME,
            Ok(Op::SvfopLocaltimestamp | Op::SvfopLocaltimestampN) => TIMESTAMP,
            Ok(Op::SvfopCurrentRole | Op::SvfopCurrentUser | Op::SvfopUser) => {
                return self.nullary("current_user", f.location);
            }
            Ok(Op::SvfopSessionUser) => return self.nullary("session_user", f.location),
            Ok(Op::SvfopCurrentCatalog) => return self.nullary("current_database", f.location),
            Ok(Op::SvfopCurrentSchema) => return self.nullary("current_schema", f.location),
            _ => return Err(SqlError::unsupported("SQL value functions")),
        };
        let now = self.nullary("now", f.location)?;
        let target = SqlType {
            typmod: f.typmod.min(MOST_DIGITS),
            ..SqlType::new(ty)
        };
        let cast = self.coerce(now, target, Ctx::Explicit, f.location)?;
        cast.ok_or_else(|| SqlError::unsupported("SQL value functions"))
    }

    /// A call of a function without arguments.
    fn nullary(&mut self, name: &str, location: i32) -> SqlResult<Expr> {
        let at = (location, self.set_calls.len());
        self.make_func(name, Vec::new(), &[], at, None)
    }
}

/// The arguments in the function's order, `at[i]` being the `i`th's place, with the defaults of
/// those the call leaves out.
pub(super) fn ordered(p: &'static ProcRow, args: Vec<Expr>, at: &[usize]) -> Vec<Expr> {
    if at.iter().enumerate().all(|(i, &at)| i == at) && args.len() >= p.args.len() {
        return args;
    }
    let mut all: Vec<Option<Expr>> = vec![None; p.args.len()];
    for (e, &at) in args.into_iter().zip(at) {
        all[at] = Some(e);
    }
    let first = p.args.len() - p.defaults.len();
    let filled = all.into_iter().enumerate().map(|(i, e)| {
        e.unwrap_or_else(|| Expr::Const {
            value: Value::Str(p.defaults[i - first].into()),
            ty: SqlType::new(UNKNOWN),
            slot: None,
        })
    });
    filled.collect()
}
