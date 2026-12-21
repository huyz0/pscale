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
        let (func, exprs) = match (name, args.len()) {
            ("lower", 1) => (Func::Lower, vec![text(0)?]),
            ("upper", 1) => (Func::Upper, vec![text(0)?]),
            ("char_length" | "character_length" | "length", 1) => {
                (Func::CharLength, vec![text(0)?])
            }
            ("octet_length", 1) => (Func::OctetLength, vec![text(0)?]),
            ("substr", 2 | 3) if matches!(args[1], Ast::Str(_)) => {
                return unsupported("SUBSTRING with a pattern");
            }
            ("substr", 2 | 3) => {
                let mut v = vec![text(0)?];
                for a in &args[1..] {
                    v.push(self.typed(a, Some(SqlType::INT4))?.0);
                }
                (Func::Substr, v)
            }
            ("abs", 1) => (Func::Abs, vec![any(0)?.0]),
            ("floor", 1) => (Func::Floor, vec![any(0)?.0]),
            ("ceil" | "ceiling", 1) => (Func::Ceil, vec![any(0)?.0]),
            ("round", 1) => (Func::Round, vec![any(0)?.0]),
            ("round", 2) => (
                Func::Round,
                vec![any(0)?.0, self.typed(&args[1], Some(SqlType::INT4))?.0],
            ),
            ("sqrt", 1) => (Func::Sqrt, vec![any(0)?.0]),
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
        let e = Expr::Func { func, args: exprs };
        match e.ty(&self.schema()) {
            Ok(t) => Ok(Op::Typed(e, t)),
            Err(x) => unsupported(format!("function {name}: {}", x.message)),
        }
    }
}
