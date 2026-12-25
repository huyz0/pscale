//! `transformColumnRef`: the columns and the relations of the queries around, by their names.

use pg_query::protobuf::ColumnRef;

use super::{Binder, string};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::Expr;
use crate::types::SqlType;

impl Binder<'_> {
    /// `transformColumnRef`.
    pub(super) fn column_ref(&mut self, c: &ColumnRef) -> SqlResult<Expr> {
        if self.clause == super::Clause::Default {
            return Err(self.err_at(
                SqlState::FEATURE_NOT_SUPPORTED,
                "cannot use column reference in DEFAULT expression",
                c.location,
            ));
        }
        let names: Vec<&str> = c.fields.iter().filter_map(string).collect();
        if names.len() != c.fields.len() {
            return Err(SqlError::unsupported("whole-row references"));
        }
        match names.as_slice() {
            [col] => self.lookup(None, col, c.location),
            [rel, col] => self.lookup(Some(rel), col, c.location),
            [schema, rel, col] => self.lookup_in(Some(schema), Some(rel), col, c.location),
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
        self.lookup_in(None, rel, col, loc)
    }

    /// The item of `FROM` called `name`, innermost query level first (`refnameNamespaceItem`).
    pub(super) fn named(&mut self, name: &str, loc: i32) -> SqlResult<Option<super::Item>> {
        for level in (0..self.scopes.len()).rev() {
            if let Some(item) = self.one_named(&self.scopes[level], name, loc)? {
                let item = item.clone();
                let inner = self.scopes.iter_mut().skip(level + 1);
                inner.for_each(|s| s.outer_ref = true);
                return Ok(Some(item));
            }
        }
        Ok(None)
    }

    /// The item of `scope` called `name`: what a `LATERAL` query sees may have two.
    fn one_named<'s>(
        &self,
        scope: &'s super::Scope,
        name: &str,
        loc: i32,
    ) -> SqlResult<Option<&'s super::Item>> {
        let items = scope.items.iter();
        let mut named = items.filter(|i| i.rel_visible && i.name.as_deref() == Some(name));
        let first = named.next();
        match named.next() {
            Some(_) => Err(self.err_at(
                SqlState::AMBIGUOUS_ALIAS,
                format!("table reference \"{name}\" is ambiguous"),
                loc,
            )),
            None => Ok(first),
        }
    }

    /// [`Self::lookup`] of `schema.rel.col`: only an unaliased table of that schema matches.
    fn lookup_in(
        &mut self,
        schema: Option<&str>,
        rel: Option<&str>,
        col: &str,
        loc: i32,
    ) -> SqlResult<Expr> {
        let levels = self.scopes.len();
        for level in (0..levels).rev() {
            let scope = &self.scopes[level];
            if let (Some(r), None) = (rel, schema) {
                self.one_named(scope, r, loc)?;
            }
            let mut found: Option<(u32, SqlType)> = None;
            let mut rel_found = false;
            let mut of_system = Vec::new();
            for item in &scope.items {
                let reachable = match rel {
                    None => item.cols_visible,
                    Some(r) => {
                        item.rel_visible
                            && item.name.as_deref() == Some(r)
                            && schema.is_none_or(|s| item.schema.as_deref() == Some(s))
                    }
                };
                if !reachable {
                    continue;
                }
                rel_found = true;
                if self.is_system_column(item, col) {
                    of_system.push(item.clone());
                }
                for c in item.cols.iter().filter(|c| *c.name == *col) {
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
                self.note_column(id);
                return Ok(Expr::Col { id, ty });
            }
            match &of_system[..] {
                [] => {}
                [item] => {
                    let e = self.system_column(item, col, loc);
                    let inner = self.scopes.iter_mut().skip(level + 1);
                    inner.for_each(|s| s.outer_ref = true);
                    return e;
                }
                _ => {
                    let e = format!("column reference \"{col}\" is ambiguous");
                    return Err(self.err_at(SqlState::AMBIGUOUS_COLUMN, e, loc));
                }
            }
            if let Some(r) = rel
                && rel_found
            {
                return Err(self.missing_column(Some(r), col, loc));
            }
        }
        if rel.is_none()
            && let Some(e) = self.scalar_item(col)
        {
            return Ok(e);
        }
        Err(self.unresolved(schema, rel, col, loc))
    }

    /// `makeWholeRowVar`, of a function in `FROM` that gives one value.
    fn scalar_item(&mut self, name: &str) -> Option<Expr> {
        let named = |i: &&super::Item| i.rel_visible && i.name.as_deref() == Some(name);
        let levels = self.scopes.iter().enumerate().rev();
        let (level, item) = levels
            .filter_map(|(at, s)| Some((at, s.items.iter().find(named)?)))
            .next()?;
        let col = item.cols.first().filter(|_| item.scalar)?;
        let e = Expr::Col {
            id: col.id,
            ty: col.ty,
        };
        let inner = self.scopes.iter_mut().skip(level + 1);
        inner.for_each(|s| s.outer_ref = true);
        Some(e)
    }
}
