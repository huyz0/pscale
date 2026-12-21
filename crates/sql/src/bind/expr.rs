//! `transformExpr`: binding expressions.

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{
    AConst, BoolExprType, BoolTestType, ColumnRef, Node, NullTestType, TypeCast, a_const,
};

use super::{Binder, inner, last_name, location, qualifier, string};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{BoolTest, Expr, Value};
use crate::resolve::Ctx;
use crate::types::{self, BOOL, INT4, INT8, NUMERIC, SqlType, UNKNOWN, type_name};

/// Postgres's system columns, which every table has and pscale does not expose.
const SYSTEM_COLUMNS: [&str; 6] = ["ctid", "xmin", "xmax", "cmin", "cmax", "tableoid"];

impl Binder<'_> {
    /// Binds an expression.
    pub(crate) fn expr(&mut self, n: &Node) -> SqlResult<Expr> {
        self.depth += 1;
        if self.depth > super::MAX_DEPTH {
            self.depth -= 1;
            return Err(SqlError::stack_depth());
        }
        let r = self.expr_inner(n);
        self.depth -= 1;
        r
    }

    fn expr_inner(&mut self, n: &Node) -> SqlResult<Expr> {
        let Some(node) = inner(n) else {
            return Err(SqlError::new(SqlState::SYNTAX_ERROR, "empty expression"));
        };
        match node {
            N::AConst(c) => self.constant(c),
            N::ColumnRef(c) => self.column_ref(c),
            N::ParamRef(p) => {
                // Postgres allows numbers up to MaxAllocSize / 4 here, so `$70000` alone fails
                // there with 42P18 at the end; the protocol binds at most 65,535 parameters, and
                // a higher number would size the parameter list by the text, so it is 42P02 here.
                if p.number < 1 || p.number > 65_535 {
                    return Err(self.err_at(
                        SqlState::UNDEFINED_PARAMETER,
                        format!("there is no parameter ${}", p.number),
                        p.location,
                    ));
                }
                let n = p.number as u32;
                let i = n as usize - 1;
                if self.params.len() <= i {
                    self.params.resize(i + 1, None);
                }
                let ty = self.params[i].unwrap_or(SqlType::new(UNKNOWN));
                Ok(Expr::Param { n, ty })
            }
            N::AExpr(a) => self.a_expr(a),
            N::BoolExpr(b) => {
                let what = match BoolExprType::try_from(b.boolop) {
                    Ok(BoolExprType::AndExpr) => "AND",
                    Ok(BoolExprType::OrExpr) => "OR",
                    _ => "NOT",
                };
                let mut args = Vec::with_capacity(b.args.len());
                for a in &b.args {
                    let e = self.expr(a)?;
                    args.push(self.coerce_boolean(e, what, location(a))?);
                }
                Ok(match what {
                    "AND" => Expr::And(args),
                    "OR" => Expr::Or(args),
                    _ => Expr::Not(Box::new(args.remove(0))),
                })
            }
            N::TypeCast(t) => self.type_cast(t),
            N::FuncCall(f) => self.func_call(f),
            N::NullTest(t) => {
                let arg = self.expr(t.arg.as_deref().unwrap_or(&Node::default()))?;
                // transformNullTest does not coerce, so an unknown parameter stays undetermined.
                let arg = match arg {
                    Expr::Param { .. } => arg,
                    other => self.resolve_unknown_as_text(other),
                };
                Ok(Expr::IsNull {
                    arg: Box::new(arg),
                    negated: t.nulltesttype == NullTestType::IsNotNull as i32,
                })
            }
            N::BooleanTest(t) => {
                let (test, what) = match BoolTestType::try_from(t.booltesttype) {
                    Ok(BoolTestType::IsTrue) => (BoolTest::IsTrue, "IS TRUE"),
                    Ok(BoolTestType::IsNotTrue) => (BoolTest::IsNotTrue, "IS NOT TRUE"),
                    Ok(BoolTestType::IsFalse) => (BoolTest::IsFalse, "IS FALSE"),
                    Ok(BoolTestType::IsNotFalse) => (BoolTest::IsNotFalse, "IS NOT FALSE"),
                    Ok(BoolTestType::IsUnknown) => (BoolTest::IsUnknown, "IS UNKNOWN"),
                    _ => (BoolTest::IsNotUnknown, "IS NOT UNKNOWN"),
                };
                let empty = Node::default();
                let a = t.arg.as_deref().unwrap_or(&empty);
                let e = self.expr(a)?;
                let arg = self.coerce_boolean(e, what, location(a))?;
                Ok(Expr::BoolTest {
                    arg: Box::new(arg),
                    test,
                })
            }
            N::CaseExpr(c) => self.case_expr(c),
            N::CoalesceExpr(c) => {
                let mut args = Vec::with_capacity(c.args.len());
                for a in &c.args {
                    args.push(self.expr(a)?);
                }
                let ty = self.common_type(&args, "COALESCE", c.location)?;
                let locs: Vec<i32> = c.args.iter().map(location).collect();
                let args = self.coerce_all(args, ty, &locs, "COALESCE")?;
                Ok(Expr::Coalesce { args, ty })
            }
            N::SubLink(s) => self.sublink(s),
            N::MinMaxExpr(m) => {
                // transformMinMaxExpr's typing, then the refusal once analysis ends.
                let what = if m.op == 1 { "GREATEST" } else { "LEAST" };
                let args = m
                    .args
                    .iter()
                    .map(|a| self.expr(a))
                    .collect::<SqlResult<Vec<Expr>>>()?;
                let ty = self.common_type(&args, what, m.location)?;
                let locs: Vec<i32> = m.args.iter().map(location).collect();
                let args = self.coerce_all(args, ty, &locs, what)?;
                self.refuse_later("GREATEST and LEAST");
                Ok(Expr::Coalesce { args, ty })
            }
            // CURRENT_DATE, CURRENT_TIMESTAMP, CURRENT_USER and the like.
            N::SqlvalueFunction(_) => Err(SqlError::unsupported("SQL value functions")),
            N::AArrayExpr(_) | N::AIndirection(_) => Err(SqlError::unsupported("arrays")),
            N::RowExpr(_) => Err(SqlError::unsupported("row constructors")),
            N::CollateClause(c) => {
                let arg = self.expr(c.arg.as_deref().unwrap_or(&Node::default()))?;
                let ty = arg.ty();
                if types::category(ty.oid) != b'S' && ty.oid != UNKNOWN {
                    return Err(self.err_at(
                        SqlState::DATATYPE_MISMATCH,
                        format!("collations are not supported by type {}", type_name(ty.oid)),
                        c.location,
                    ));
                }
                Err(SqlError::unsupported("COLLATE"))
            }
            N::SetToDefault(d) => Err(self.err_at(
                SqlState::SYNTAX_ERROR,
                "DEFAULT is not allowed in this context",
                d.location,
            )),
            N::GroupingFunc(_) => Err(SqlError::unsupported("GROUPING")),
            other => Err(SqlError::unsupported(&format!(
                "the expression {}",
                format!("{other:?}").split('(').next().unwrap_or("?")
            ))),
        }
    }

    /// `make_const`.
    fn constant(&mut self, c: &AConst) -> SqlResult<Expr> {
        let slot = u32::try_from(c.location).ok();
        if c.isnull {
            return Ok(Expr::Const {
                value: Value::Null,
                ty: SqlType::new(UNKNOWN),
                slot: None,
            });
        }
        Ok(match &c.val {
            Some(a_const::Val::Ival(i)) => Expr::Const {
                value: Value::Int(i64::from(i.ival)),
                ty: SqlType::new(INT4),
                slot,
            },
            // make_const: an integer too long for the lexer's int4 (the grammar folds a unary
            // minus into it) is int4 if it fits, else int8, else numeric.
            Some(a_const::Val::Fval(f)) => match parse_int8(&f.fval) {
                Some(v) => Expr::Const {
                    value: Value::Int(v),
                    ty: SqlType::new(if i32::try_from(v).is_ok() { INT4 } else { INT8 }),
                    slot,
                },
                None => Expr::Const {
                    value: Value::Numeric(f.fval.clone()),
                    ty: SqlType::new(NUMERIC),
                    slot,
                },
            },
            Some(a_const::Val::Boolval(b)) => Expr::Const {
                value: Value::Bool(b.boolval),
                ty: SqlType::new(BOOL),
                slot: None,
            },
            Some(a_const::Val::Sval(s)) => Expr::Const {
                value: Value::Str(s.sval.clone()),
                ty: SqlType::new(UNKNOWN),
                slot,
            },
            Some(a_const::Val::Bsval(_)) => return Err(SqlError::unsupported("bit strings")),
            None => Expr::Const {
                value: Value::Null,
                ty: SqlType::new(UNKNOWN),
                slot: None,
            },
        })
    }

    /// An `unknown` value where a type is needed and nothing chooses one: `text`.
    pub(crate) fn resolve_unknown_as_text(&mut self, e: Expr) -> Expr {
        if e.ty().oid != UNKNOWN {
            return e;
        }
        match e {
            // An unknown parameter becomes text, as variable_coerce_param_hook makes it.
            Expr::Param { .. } => self
                .coerce_implicit(e.clone(), SqlType::new(types::TEXT), -1)
                .unwrap_or(e),
            other => Expr::Cast {
                arg: Box::new(other),
                ty: SqlType::new(types::TEXT),
                kind: crate::ir::CastKind::Io,
            },
        }
    }

    /// `transformColumnRef`.
    fn column_ref(&mut self, c: &ColumnRef) -> SqlResult<Expr> {
        let names: Vec<&str> = c.fields.iter().filter_map(string).collect();
        if names.len() != c.fields.len() {
            return Err(SqlError::unsupported("whole-row references"));
        }
        match names.as_slice() {
            [col] => self.lookup(None, col, c.location),
            [rel, col] => self.lookup(Some(rel), col, c.location),
            [_schema, rel, col] => self.lookup(Some(rel), col, c.location),
            _ => Err(self.err_at(
                SqlState::SYNTAX_ERROR,
                format!(
                    "improper qualified name (too many dotted names): {}",
                    names.join(".")
                ),
                c.location,
            )),
        }
    }

    /// Finds a column by name, innermost query level first.
    pub(crate) fn lookup(&mut self, rel: Option<&str>, col: &str, loc: i32) -> SqlResult<Expr> {
        let levels = self.scopes.len();
        for level in (0..levels).rev() {
            let scope = &self.scopes[level];
            let mut found: Option<(u32, SqlType)> = None;
            let mut rel_found = false;
            for item in &scope.items {
                let reachable = match rel {
                    None => item.cols_visible,
                    Some(r) => item.rel_visible && item.name.as_deref() == Some(r),
                };
                if !reachable {
                    continue;
                }
                rel_found = true;
                for c in item.cols.iter().filter(|c| c.name == col) {
                    if found.is_some() {
                        let shown = rel.map_or(col.to_string(), |r| format!("{r}.{col}"));
                        return Err(self.err_at(
                            SqlState::AMBIGUOUS_COLUMN,
                            format!("column reference \"{shown}\" is ambiguous"),
                            loc,
                        ));
                    }
                    found = Some((c.id, c.ty));
                }
            }
            if let Some((id, ty)) = found {
                if level + 1 < levels {
                    for s in &mut self.scopes[level + 1..] {
                        s.outer_ref = true;
                    }
                }
                return Ok(Expr::Col { id, ty });
            }
            if let Some(r) = rel
                && rel_found
            {
                if SYSTEM_COLUMNS.contains(&col) {
                    return Err(SqlError::unsupported("system columns"));
                }
                return Err(self.err_at(
                    SqlState::UNDEFINED_COLUMN,
                    format!("column {r}.{col} does not exist"),
                    loc,
                ));
            }
        }
        let blocked = self
            .scopes
            .iter()
            .flat_map(|s| &s.blocked)
            .find(|i| match rel {
                Some(r) => i.rel_visible && i.name.as_deref() == Some(r),
                None => i.cols_visible && i.cols.iter().any(|c| c.name == col),
            })
            .and_then(|i| i.name.clone());
        if let Some(name) = blocked {
            return Err(self
                .err_at(
                    SqlState::INVALID_COLUMN_REFERENCE,
                    format!("invalid reference to FROM-clause entry for table \"{name}\""),
                    loc,
                )
                .with_detail(
                    "The combining JOIN type must be INNER or LEFT for a LATERAL reference.",
                ));
        }
        match rel {
            Some(r) => {
                // errorMissingRTE: searchRangeTableForRel finds an entry by its name, visible
                // or not, or a table by its own name behind an alias.
                let entry = self
                    .scopes
                    .iter()
                    .flat_map(|s| s.items.iter().chain(&s.hidden))
                    .find(|i| {
                        i.name.as_deref() == Some(r)
                            || (i.table.as_deref() == Some(r) && i.name.is_some())
                    })
                    .map(|i| i.name.clone().unwrap_or_default());
                Err(match entry {
                    Some(a) => {
                        let hint = if a == r {
                            format!(
                                "There is an entry for table \"{r}\", but it cannot be referenced from this part of the query."
                            )
                        } else {
                            format!("Perhaps you meant to reference the table alias \"{a}\".")
                        };
                        self.err_at(
                            SqlState::UNDEFINED_TABLE,
                            format!("invalid reference to FROM-clause entry for table \"{r}\""),
                            loc,
                        )
                        .with_hint(hint)
                    }
                    None => self.err_at(
                        SqlState::UNDEFINED_TABLE,
                        format!("missing FROM-clause entry for table \"{r}\""),
                        loc,
                    ),
                })
            }
            None => {
                let is_rel = self
                    .scopes
                    .iter()
                    .flat_map(|s| &s.items)
                    .any(|i| i.rel_visible && i.name.as_deref() == Some(col));
                if is_rel {
                    return Err(SqlError::unsupported("whole-row references"));
                }
                let has_table = self
                    .scopes
                    .iter()
                    .flat_map(|s| &s.items)
                    .any(|i| i.table.is_some());
                if has_table && SYSTEM_COLUMNS.contains(&col) {
                    return Err(SqlError::unsupported("system columns"));
                }
                Err(self.err_at(
                    SqlState::UNDEFINED_COLUMN,
                    format!("column \"{col}\" does not exist"),
                    loc,
                ))
            }
        }
    }

    /// `transformTypeCast`.
    fn type_cast(&mut self, t: &TypeCast) -> SqlResult<Expr> {
        let empty = Node::default();
        let arg_node = t.arg.as_deref().unwrap_or(&empty);
        let target = self.type_name(t.type_name.as_ref())?;
        let e = self.expr(arg_node)?;
        let source = e.ty();
        let loc = if t.location >= 0 {
            t.location
        } else {
            location(arg_node)
        };
        self.coerce(e, target, Ctx::Explicit, loc)?.ok_or_else(|| {
            self.err_at(
                SqlState::CANNOT_COERCE,
                format!(
                    "cannot cast type {} to {}",
                    type_name(source.oid),
                    types::type_name_with_typmod(SqlType::new(target.oid))
                ),
                loc,
            )
        })
    }

    /// `typenameTypeIdAndMod`.
    pub(crate) fn type_name(
        &mut self,
        t: Option<&pg_query::protobuf::TypeName>,
    ) -> SqlResult<SqlType> {
        let Some(t) = t else {
            return Err(SqlError::new(SqlState::SYNTAX_ERROR, "missing type name"));
        };
        if !t.array_bounds.is_empty() {
            return Err(SqlError::unsupported("arrays"));
        }
        if t.pct_type || t.setof {
            return Err(SqlError::unsupported("%TYPE and SETOF"));
        }
        let name = last_name(&t.names);
        let mut mods = Vec::with_capacity(t.typmods.len());
        for m in &t.typmods {
            match inner(m) {
                Some(N::AConst(AConst {
                    val: Some(a_const::Val::Ival(i)),
                    ..
                })) => mods.push(i.ival),
                _ => {
                    return Err(self.err_at(
                        SqlState::SYNTAX_ERROR,
                        "type modifiers must be simple constants or identifiers",
                        t.location,
                    ));
                }
            }
        }
        // The grammar writes `char` with no length as pg_catalog.bpchar with typmod 1, and the
        // bare name `bpchar` with none; both arrive here with their modifiers spelled out.
        types::resolve_type_name(qualifier(&t.names), name, &mods, false).map_err(|mut e| {
            if e.position.is_none() {
                e.position = crate::error::char_position(self.sql, t.location);
            }
            e
        })
    }
}

/// Postgres 16+'s integer literal forms (`pg_strtoint64_safe`): decimal, `0x`, `0o`, `0b`,
/// with `_` between digits; `None` when it does not fit `int8` or is not an integer.
pub(crate) fn parse_int8(s: &str) -> Option<i64> {
    let (neg, body) = match s.strip_prefix('-') {
        Some(b) => (true, b),
        None => (false, s.strip_prefix('+').unwrap_or(s)),
    };
    let (radix, digits) = match body.get(..2) {
        Some("0x" | "0X") => (16, &body[2..]),
        Some("0o" | "0O") => (8, &body[2..]),
        Some("0b" | "0B") => (2, &body[2..]),
        _ => (10, body),
    };
    if digits.is_empty()
        || digits.starts_with('_')
        || digits.ends_with('_')
        || digits.contains("__")
    {
        return None;
    }
    let mut v: i128 = 0;
    for c in digits.chars().filter(|c| *c != '_') {
        v = v * radix + i128::from(c.to_digit(radix as u32)?);
        if v > i128::from(i64::MAX) + 1 {
            return None;
        }
    }
    let v = if neg { -v } else { v };
    i64::try_from(v).ok()
}

#[cfg(test)]
mod tests {
    use super::parse_int8;

    #[test]
    fn integer_literals_as_postgres_reads_them() {
        assert_eq!(parse_int8("2147483648"), Some(2_147_483_648));
        assert_eq!(parse_int8("-9223372036854775808"), Some(i64::MIN));
        assert_eq!(parse_int8("9223372036854775808"), None);
        assert_eq!(parse_int8("0x10"), Some(16));
        assert_eq!(parse_int8("0o17"), Some(15));
        assert_eq!(parse_int8("0b101"), Some(5));
        assert_eq!(parse_int8("1_000_000"), Some(1_000_000));
        assert_eq!(parse_int8("1.5"), None);
        assert_eq!(parse_int8("1__0"), None);
        assert_eq!(parse_int8("_1"), None);
        assert_eq!(parse_int8(""), None);
    }
}
