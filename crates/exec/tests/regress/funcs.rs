//! Function calls the executor runs, resolved as Postgres resolves them
//! for the regression statements' argument types.

use pscale_exec::expr::{Expr, Func};
use pscale_exec::types::SqlType;

use super::plan::{Op, R, Scope, unsupported};
use super::sql::Ast;

impl Scope<'_> {
    pub(super) fn func(&self, name: &str, args: &[Ast]) -> R<Op> {
        let text = |i: usize| self.typed(&args[i], Some(SqlType::TEXT)).map(|x| x.0);
        let any = |i: usize| self.typed(&args[i], None);
        let int = |i: usize| self.typed(&args[i], Some(SqlType::INT4)).map(|x| x.0);
        let exprs = match (name, args.len()) {
            (
                "lower" | "upper" | "char_length" | "character_length" | "length" | "octet_length",
                1,
            ) => vec![text(0)?],
            ("substr", 2 | 3) if matches!(args[1], Ast::Str(_)) => {
                return unsupported("SUBSTRING with a pattern");
            }
            ("substr", 2) => vec![text(0)?, int(1)?],
            ("substr", 3) => vec![text(0)?, int(1)?, int(2)?],
            ("abs" | "floor" | "ceil" | "ceiling" | "round" | "sqrt", 1) => vec![any(0)?.0],
            ("round", 2) => vec![any(0)?.0, int(1)?],
            ("coalesce", _) => {
                let t = self.common(args.iter())?;
                let v = args
                    .iter()
                    .map(|a| Ok(self.typed(a, Some(t))?.0))
                    .collect::<R<Vec<_>>>()?;
                return Ok(Op::Typed(Expr::Coalesce(v), t));
            }
            ("nullif", 2) => {
                let (l, r, t) = self.pair(&args[0], &args[1], false)?;
                return Ok(Op::Typed(
                    Expr::NullIf {
                        left: Box::new(l),
                        right: Box::new(r),
                    },
                    t,
                ));
            }
            _ => return unsupported(format!("function {name}/{}", args.len())),
        };
        let schema = self.schema();
        let kinds: Vec<_> = exprs
            .iter()
            .filter_map(|e| Some(e.ty(&schema).ok()?.kind))
            .collect();
        let Some(func) = Func::named(name, &kinds) else {
            return unsupported(format!("function {name} of {kinds:?}"));
        };
        Ok(Op::Typed(Expr::Func { func, args: exprs }, func.ret()))
    }
}
