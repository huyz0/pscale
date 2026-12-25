//! A bound expression as Postgres writes it back (`ruleutils.c`): what `pg_get_expr` and
//! `pg_get_constraintdef` give for a default or a `CHECK` of the catalog.

mod call;
mod parens;
mod value;

use pscale_exec::func::quote_ident;
use pscale_exec::scalar::Style;

use crate::bind::{bind_check, bind_default, stored};
use crate::catalog::{CheckDef, ColumnDef, MemCatalog, TableDef};
use crate::error::SqlResult;
use crate::ir::{ArrayForm, BoolTest, Bounds, CastKind, Expr, Form, Value};
use crate::pgcat::pg;
use crate::plan::interval_literal;
use crate::types::{Oid, SqlType, UNKNOWN, array_type, type_name_with_typmod};

use parens::{Kind, needs_parens};
use value::{literal, untyped};

/// The default of `column` as `pg_get_expr` writes it, dates in `style`; with `pretty`, only the
/// parentheses that are needed. None if it has none.
pub fn shown_default(column: &ColumnDef, style: &Style, pretty: bool) -> SqlResult<Option<String>> {
    let Some(text) = &column.default else {
        return Ok(None);
    };
    let e = bind_default("", &stored(text, &column.name)?, column)?;
    let mut p = Printer::new(&[], style, pretty);
    match (literal(&e), interval_literal(&e)) {
        // Postgres keeps no such default.
        (Some(Value::Null), _) => return Ok(None),
        (_, Some(of)) if literal(of) == Some(&Value::Null) => return Ok(None),
        // The column's modifier is the constant's, too.
        (_, Some(of)) if column.ty.typmod < 0 => {
            let value = literal(of).unwrap_or(&Value::Null);
            let text = Value::Str(p.text_of(value, e.ty())?);
            p.constant(&text, column.ty, true, false)?;
        }
        _ => p.expr(&e, false)?,
    }
    Ok(Some(p.out))
}

/// The condition of `check`, one of `table`'s, as `pg_get_expr` writes it.
pub fn shown_check(
    table: &TableDef,
    check: &CheckDef,
    style: &Style,
    pretty: bool,
) -> SqlResult<String> {
    let condition = stored(&check.expr, &check.name)?;
    let e = bind_check(&MemCatalog::new(), "", &condition, table)?;
    let mut p = Printer::new(&table.columns, style, pretty);
    p.expr(&e, false)?;
    Ok(p.out)
}

/// `check` as `pg_get_constraintdef` writes it.
pub fn shown_constraint(
    table: &TableDef,
    check: &CheckDef,
    style: &Style,
    pretty: bool,
) -> SqlResult<String> {
    let mut out = format!("CHECK ({})", shown_check(table, check, style, pretty)?);
    if check.no_inherit {
        out.push_str(" NO INHERIT");
    }
    if !check.valid {
        out.push_str(" NOT VALID");
    }
    Ok(out)
}

/// `deparse_context`.
struct Printer<'a> {
    out: String,
    /// The columns that ids stand for, by ordinal.
    columns: &'a [ColumnDef],
    style: &'a Style,
    pretty: bool,
    /// How far `CASE`s indent their parts.
    indent: usize,
}

impl<'a> Printer<'a> {
    fn new(columns: &'a [ColumnDef], style: &'a Style, pretty: bool) -> Self {
        Printer {
            out: String::new(),
            columns,
            style,
            pretty,
            indent: 0,
        }
    }

    fn push(&mut self, s: &str) {
        self.out.push_str(s);
    }

    /// Runs `f` between the parentheses that everything but pretty text has around it.
    fn grouped(&mut self, f: impl FnOnce(&mut Self) -> SqlResult<()>) -> SqlResult<()> {
        if !self.pretty {
            self.push("(");
        }
        f(self)?;
        if !self.pretty {
            self.push(")");
        }
        Ok(())
    }

    /// `get_rule_expr_paren`: `e` as a part of one of kind `of`.
    fn part(&mut self, e: &Expr, implicit: bool, of: Kind<'_>, first: bool) -> SqlResult<()> {
        let parens = self.pretty && needs_parens(e, of, first);
        if parens {
            self.push("(");
        }
        self.expr(e, implicit)?;
        if parens {
            self.push(")");
        }
        Ok(())
    }

    fn list(&mut self, es: &[Expr]) -> SqlResult<()> {
        for (i, e) in es.iter().enumerate() {
            if i > 0 {
                self.push(", ");
            }
            self.expr(e, true)?;
        }
        Ok(())
    }

    /// `parts` with `between` them.
    fn joined(&mut self, whole: &Expr, parts: &[Expr], between: &str) -> SqlResult<()> {
        self.grouped(|p| {
            for (i, e) in parts.iter().enumerate() {
                if i > 0 {
                    p.push(between);
                }
                p.part(e, false, Kind::of(whole), i == 0)?;
            }
            Ok(())
        })
    }

    /// `get_rule_expr`: `e`, and a cast around it that the text did not ask for if `implicit`.
    fn expr(&mut self, e: &Expr, implicit: bool) -> SqlResult<()> {
        let of = Kind::of(e);
        match e {
            Expr::Col { id, .. } => {
                let c = self.columns.get(*id as usize);
                self.push(&quote_ident(c.map_or("", |c| &c.name)));
            }
            Expr::Const { value, ty, .. } => self.constant(value, *ty, true, implicit)?,
            Expr::Param { n, .. } => self.push(&format!("${n}")),
            Expr::Cast {
                arg,
                ty,
                kind,
                form,
            } => self.cast(e, (arg, *ty, *kind), form, implicit)?,
            Expr::Op { oid, args, .. } => self.grouped(|p| match &args[..] {
                [one] => {
                    p.push(operator(*oid));
                    p.push(" ");
                    p.part(one, true, of, true)
                }
                [left, right] => p.around(of, (left, right), &format!(" {} ", operator(*oid))),
                _ => Ok(()),
            })?,
            Expr::Func {
                oid, args, form, ..
            } => self.call(e, *oid, args, form)?,
            Expr::And(args) => self.joined(e, args, " AND ")?,
            Expr::Or(args) => self.joined(e, args, " OR ")?,
            Expr::Not(arg) => self.grouped(|p| {
                p.push("NOT ");
                p.part(arg, false, of, true)
            })?,
            Expr::IsNull { arg, negated } => self.grouped(|p| {
                match &**arg {
                    tested @ Expr::Cast { arg, .. } if untyped(tested) => p.expr(arg, true)?,
                    _ => p.part(arg, true, of, true)?,
                }
                p.push(if *negated { " IS NOT NULL" } else { " IS NULL" });
                Ok(())
            })?,
            Expr::BoolTest { arg, test } => self.grouped(|p| {
                p.part(arg, false, of, true)?;
                p.push(match test {
                    BoolTest::IsTrue => " IS TRUE",
                    BoolTest::IsNotTrue => " IS NOT TRUE",
                    BoolTest::IsFalse => " IS FALSE",
                    BoolTest::IsNotFalse => " IS NOT FALSE",
                    BoolTest::IsUnknown => " IS UNKNOWN",
                    BoolTest::IsNotUnknown => " IS NOT UNKNOWN",
                });
                Ok(())
            })?,
            Expr::Distinct { args, negated, .. } => {
                let [left, right] = &args[..] else {
                    return Ok(());
                };
                let test = |p: &mut Self| p.around(of, (left, right), " IS DISTINCT FROM ");
                match negated {
                    false => self.grouped(test)?,
                    true => self.grouped(|p| {
                        p.push("NOT ");
                        p.grouped(test)
                    })?,
                }
            }
            Expr::Case {
                whens,
                otherwise,
                ty,
                form,
                operand,
            } => {
                let simple = matches!(form, Form::Simple);
                let operand = operand.as_ref().map(|(o, _)| &**o);
                self.case((operand, simple), whens, otherwise.as_deref(), *ty)?;
            }
            Expr::Coalesce { args, .. } => self.named("COALESCE", args)?,
            Expr::Extreme { greatest, args, .. } => {
                self.named(if *greatest { "GREATEST" } else { "LEAST" }, args)?;
            }
            Expr::NullIf { args, .. } => self.named("NULLIF", args)?,
            Expr::InList { arg, list, op, all } => self.in_list(of, arg, list, (*op, *all))?,
            Expr::Array { form, args, ty } => self.array(of, form, args, *ty)?,
            Expr::Agg { .. }
            | Expr::Window { .. }
            | Expr::Set { .. }
            | Expr::Init { .. }
            | Expr::Subplan { .. }
            | Expr::Subquery { .. } => {
                return Err(crate::error::SqlError::internal(
                    "not an expression of the catalog",
                ));
            }
        }
        Ok(())
    }

    fn around(&mut self, of: Kind<'_>, (left, right): (&Expr, &Expr), op: &str) -> SqlResult<()> {
        self.part(left, true, of, true)?;
        self.push(op);
        self.part(right, true, of, false)
    }

    fn named(&mut self, name: &str, args: &[Expr]) -> SqlResult<()> {
        self.push(name);
        self.push("(");
        self.list(args)?;
        self.push(")");
        Ok(())
    }

    /// `appendContextKeyword`: `word` on a line of its own, in plain text too.
    fn line(&mut self, word: &str) {
        self.out.truncate(self.out.trim_end_matches(' ').len());
        self.out.push('\n');
        // `PRETTYINDENT_LIMIT`: deep ones go around.
        let by = match self.indent < 40 {
            true => self.indent,
            false => (40 + (self.indent - 40) / 4) % 40,
        };
        self.push(&" ".repeat(by));
        self.push(word);
    }

    fn case(
        &mut self,
        (operand, simple): (Option<&Expr>, bool),
        whens: &[(Expr, Expr)],
        otherwise: Option<&Expr>,
        ty: SqlType,
    ) -> SqlResult<()> {
        self.line("CASE");
        self.indent += 4;
        let sides = |e: &Expr| match e {
            Expr::Op { args, .. } if simple && args.len() == 2 => Some(args.clone()),
            _ => None,
        };
        let first = whens
            .first()
            .and_then(|(c, _)| sides(c))
            .map(|s| uncast(&s[0]).clone());
        if let Some(of) = operand.or(first.as_ref()) {
            self.push(" ");
            self.expr(of, true)?;
        }
        for (condition, value) in whens {
            self.line("WHEN ");
            match sides(condition) {
                Some(s) if operand.is_none() => self.expr(&s[1], false)?,
                _ => self.expr(condition, false)?,
            }
            self.push(" THEN ");
            self.expr(value, true)?;
        }
        self.line("ELSE ");
        match otherwise {
            Some(e) => self.expr(e, true)?,
            None => self.constant(&Value::Null, ty, true, true)?,
        }
        self.indent -= 4;
        self.line("END");
        Ok(())
    }

    /// `x IN (..)`, which is `x = ANY (ARRAY[..])`.
    fn in_list(
        &mut self,
        of: Kind<'_>,
        arg: &Expr,
        list: &[Expr],
        (op, all): (Oid, bool),
    ) -> SqlResult<()> {
        // The array is of the values' common type and then cast to the operator's.
        let below: Option<Vec<Expr>> = { list.iter() }
            .map(|e| match e {
                Expr::Cast {
                    arg,
                    form: Form::Plain,
                    kind: CastKind::Relabel,
                    ..
                } => Some((**arg).clone()),
                _ => None,
            })
            .collect();
        // The value is of that type, too.
        let common = match arg {
            Expr::Cast {
                arg,
                form: Form::Plain,
                ..
            } => arg.ty().oid,
            _ => UNKNOWN,
        };
        let below = below.filter(|b| b.iter().all(|e| e.ty().oid == common));
        let to = list.first().map_or(UNKNOWN, |e| e.ty().oid);
        self.grouped(|p| {
            p.part(arg, true, of, true)?;
            p.push(&format!(
                " {} {} (",
                operator(op),
                if all { "ALL" } else { "ANY" }
            ));
            match below {
                Some(b) => {
                    p.grouped(|p| {
                        p.push("ARRAY[");
                        p.list(&b)?;
                        p.push("]");
                        Ok(())
                    })?;
                    let ty = SqlType::new(array_type(to).unwrap_or(to));
                    p.push(&format!("]::{}", type_name_with_typmod(ty))[1..]);
                }
                None => {
                    p.push("ARRAY[");
                    p.list(list)?;
                    p.push("]");
                }
            }
            p.push(")");
            Ok(())
        })
    }

    fn array(
        &mut self,
        of: Kind<'_>,
        form: &ArrayForm,
        args: &[Expr],
        ty: SqlType,
    ) -> SqlResult<()> {
        match (form, args) {
            (ArrayForm::Build { .. }, _) => {
                self.push("ARRAY[");
                self.list(args)?;
                self.push("]");
                if args.is_empty() {
                    self.push(&format!(
                        "::{}",
                        type_name_with_typmod(SqlType::new(ty.oid))
                    ));
                }
            }
            (ArrayForm::Element, [of, at @ ..]) => {
                self.base(of)?;
                for e in at {
                    self.push("[");
                    self.expr(e, false)?;
                    self.push("]");
                }
            }
            (ArrayForm::Slice(bounds), [of, at @ ..]) => {
                self.base(of)?;
                let mut at = at.iter();
                for Bounds { lower, upper } in bounds {
                    self.push("[");
                    if *lower && let Some(e) = at.next() {
                        self.expr(e, false)?;
                    }
                    self.push(":");
                    if *upper && let Some(e) = at.next() {
                        self.expr(e, false)?;
                    }
                    self.push("]");
                }
            }
            (ArrayForm::Any { op, all }, [value, array]) => self.grouped(|p| {
                p.part(value, true, of, true)?;
                p.push(&format!(
                    " {} {} (",
                    operator(*op),
                    if *all { "ALL" } else { "ANY" }
                ));
                p.part(array, true, of, false)?;
                p.push(")");
                Ok(())
            })?,
            (ArrayForm::Variadic(oid), [before @ .., last]) => {
                self.push(function(*oid));
                self.push("(");
                self.list(before)?;
                self.push(if before.is_empty() {
                    "VARIADIC "
                } else {
                    ", VARIADIC "
                });
                self.expr(last, true)?;
                self.push(")");
            }
            _ => {
                return Err(crate::error::SqlError::internal(
                    "not an expression of the catalog",
                ));
            }
        }
        Ok(())
    }

    /// What is subscripted, in parentheses unless it is a column.
    fn base(&mut self, of: &Expr) -> SqlResult<()> {
        if let Expr::Col { .. } = of {
            return self.expr(of, false);
        }
        self.push("(");
        self.expr(of, false)?;
        self.push(")");
        Ok(())
    }
}

/// `strip_implicit_coercions`.
fn uncast(e: &Expr) -> &Expr {
    match e {
        Expr::Cast {
            arg,
            form: Form::Plain,
            ..
        } if literal(e).is_none() => uncast(arg),
        _ => e,
    }
}

fn operator(oid: Oid) -> &'static str {
    let at = pg().op_by_oid.get(&oid);
    at.map_or("???", |at| pg().operators[*at].name)
}

fn function(oid: Oid) -> &'static str {
    let p = pg().procs.iter().find(|p| p.oid == oid);
    p.map_or("???", |p| p.name)
}
