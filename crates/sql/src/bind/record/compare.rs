//! Comparisons of rows, and whether their fields are null.

use super::{is_record, is_row, known};
use crate::bind::Binder;
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{ArrayForm, Expr};
use crate::types::{self, BOOL, RECORD, RECORDARRAY, SqlType};

impl Binder<'_> {
    /// `make_op`, but of two `ROW(..)`s field by field.
    pub(in crate::bind) fn compare(
        &mut self,
        name: &str,
        left: Expr,
        right: Expr,
        loc: i32,
    ) -> SqlResult<Expr> {
        if !(is_row(&left) && is_row(&right)) {
            return self.make_op(name, Some(left), right, loc);
        }
        let (Expr::Array { args: l, .. }, Expr::Array { args: r, .. }) = (left, right) else {
            return Err(SqlError::internal("two rows"));
        };
        self.compare_rows(name, l, r, loc)
    }

    fn same_length(&self, l: &[Expr], r: &[Expr], loc: i32) -> SqlResult<()> {
        if l.len() == r.len() {
            return Ok(());
        }
        let message = "unequal number of entries in row expressions";
        Err(self.err_at(SqlState::SYNTAX_ERROR, message, loc))
    }

    /// `make_row_comparison_op`.
    fn compare_rows(
        &mut self,
        name: &str,
        l: Vec<Expr>,
        r: Vec<Expr>,
        loc: i32,
    ) -> SqlResult<Expr> {
        self.same_length(&l, &r, loc)?;
        if l.is_empty() {
            let message = "cannot compare rows of zero length";
            return Err(self.err_at(SqlState::FEATURE_NOT_SUPPORTED, message, loc));
        }
        let pairs: Vec<_> = l.into_iter().zip(r).collect();
        let mut all = Vec::with_capacity(pairs.len());
        for (l, r) in &pairs {
            let e = self.make_op(name, Some(l.clone()), r.clone(), loc)?;
            let ty = e.ty();
            if ty.oid != BOOL {
                let message = format!(
                    "row comparison operator must yield type boolean, not type {}",
                    self.shown(ty)
                );
                return Err(self.err_at(SqlState::DATATYPE_MISMATCH, message, loc));
            }
            all.push(e);
        }
        let (Some(last), n) = (all.pop(), all.len()) else {
            return Err(SqlError::internal("a row of no fields"));
        };
        if n == 0 {
            return Ok(last);
        }
        let op = name.strip_prefix("pg_catalog.").unwrap_or(name);
        let (less, loose) = match op {
            "=" | "<>" => {
                all.push(last);
                return Ok(match op {
                    "=" => Expr::And(all),
                    _ => Expr::Or(all),
                });
            }
            "<" | "<=" => ("<", "<="),
            ">" | ">=" => (">", ">="),
            _ => {
                let message =
                    format!("could not determine interpretation of row comparison operator {name}");
                let e = self.err_at(SqlState::FEATURE_NOT_SUPPORTED, message, loc);
                let hint =
                    "Row comparison operators must be associated with btree operator families.";
                return Err(e.with_hint(hint));
            }
        };
        if pairs.iter().any(|(l, r)| l.draws() || r.draws()) {
            return Err(SqlError::unsupported("comparing rows of changing values"));
        }
        // The first fields that differ decide: `a < x OR (a = x AND ..)`. That `a <= x` follows,
        // and is what an index can be searched by.
        let mut e = last;
        for (l, r) in pairs[..n].iter().rev() {
            let less = self.make_op(less, Some(l.clone()), r.clone(), loc)?;
            let same = self.make_op("=", Some(l.clone()), r.clone(), loc)?;
            e = Expr::Or(vec![less, Expr::And(vec![same, e])]);
        }
        let (l, r) = pairs[0].clone();
        let bound = self.make_op(loose, Some(l), r, loc)?;
        Ok(Expr::And(vec![bound, e]))
    }

    /// `make_row_distinct_op`.
    pub(in crate::bind) fn distinct_rows(
        &mut self,
        l: &[Expr],
        r: &[Expr],
        negated: bool,
        loc: i32,
    ) -> SqlResult<Expr> {
        self.same_length(l, r, loc)?;
        let mut any = Vec::with_capacity(l.len());
        for (l, r) in l.iter().zip(r) {
            let Expr::Op { oid, args, .. } = self.make_op("=", Some(l.clone()), r.clone(), loc)?
            else {
                return Err(SqlError::internal("= did not bind"));
            };
            any.push(Expr::Distinct {
                eq: oid,
                args,
                negated: false,
            });
        }
        let distinct = match any.len() {
            0 => known(false),
            1 => any.remove(0),
            _ => Expr::Or(any),
        };
        Ok(match negated {
            true => Expr::Not(Box::new(distinct)),
            false => distinct,
        })
    }

    /// `arg IS NULL` of a record: whether all its fields are null; `IS NOT NULL`, whether none is.
    pub(in crate::bind) fn row_null_test(&self, arg: Expr, negated: bool) -> Expr {
        if !is_row(&arg) {
            return Expr::Array {
                form: ArrayForm::AllNull(!negated),
                args: vec![arg],
                ty: SqlType::new(BOOL),
            };
        }
        let Expr::Array { args, .. } = arg else {
            return known(true);
        };
        let each = |arg| Expr::IsNull {
            arg: Box::new(arg),
            negated,
        };
        let mut all: Vec<Expr> = args.into_iter().map(each).collect();
        match all.len() {
            0 => known(true),
            1 => all.remove(0),
            _ => Expr::And(all),
        }
    }

    /// Refuses to compare records whose fields differ in type or number: Postgres fails at the
    /// first two that do, if it comes to them.
    pub(in crate::bind) fn alike(&self, l: SqlType, r: SqlType) -> SqlResult<()> {
        if !(is_record(l) && is_record(r)) {
            return Ok(());
        }
        let unlike = || SqlError::unsupported("comparing rows of different types");
        let (Some(a), Some(b)) = (self.fields_in(l), self.fields_in(r)) else {
            return Ok(());
        };
        if a.fields.len() != b.fields.len() {
            return Err(unlike());
        }
        for (a, b) in a.fields.iter().zip(&b.fields) {
            if a.1.oid != b.1.oid {
                return Err(unlike());
            }
            self.alike(a.1, b.1)?;
        }
        Ok(())
    }

    /// Whether `has` holds for the type of every value that records of type `ty` are compared by.
    pub(in crate::bind) fn every_field(&self, ty: SqlType, has: fn(u32) -> bool) -> bool {
        match (self.fields_in(ty), ty.oid) {
            (Some(row), _) => row.fields.iter().all(|f| self.every_field(f.1, has)),
            (None, RECORD | RECORDARRAY) => false,
            _ => has(types::element_type(ty.oid).unwrap_or(ty.oid)),
        }
    }

    /// `select_common_type` of records, `types` in the order it looks at them, which are at `locs`.
    pub(in crate::bind) fn common_rows(
        &self,
        types: &[SqlType],
        what: &str,
        locs: &[i32],
    ) -> SqlResult<()> {
        let mut rows = types.iter().enumerate().filter(|(_, t)| is_record(**t));
        let Some((_, first)) = rows.next() else {
            return Ok(());
        };
        let is_named = |t: SqlType| self.row_oid(t).is_some();
        let Some((at, other)) =
            rows.find(|(_, t)| *t != first && (is_named(**t) || is_named(*first)))
        else {
            return Ok(());
        };
        let at = locs.get(at).copied().unwrap_or(-1);
        let (a, b) = (self.shown(*first), self.shown(*other));
        Err(match is_named(*other) && is_named(*first) {
            true => {
                let what = if what == "CASE" { "CASE/WHEN" } else { what };
                let message = format!("{what} could not convert type {b} to {a}");
                self.err_at(SqlState::CANNOT_COERCE, message, at)
            }
            false => {
                let message = format!("{what} types {a} and {b} cannot be matched");
                self.err_at(SqlState::DATATYPE_MISMATCH, message, at)
            }
        })
    }
}
