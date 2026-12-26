//! `JOIN` (`transformJoinOnClause`, `transformJoinUsingClause`).

use pg_query::protobuf::{JoinExpr, JoinType, Node};

use super::locks::Kind;
use super::scope::visible_cols;
use super::{Binder, Clause, Item, ScopeCol, string};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{ColId, Expr, JoinKind, Rel};

impl Binder<'_> {
    /// Says of `items`, which are those of `rel`, that an outer join may find no row of theirs;
    /// where a whole one of them is a value, with a column in `rel` to tell that by.
    fn nullable(&mut self, rel: Rel, items: &mut [Item]) -> Rel {
        let mark = self.marks.then(|| self.new_col("", ""));
        for item in items {
            item.whole.nullable = true;
            item.whole.mark = item.whole.mark.or(mark);
        }
        let Some(mark) = mark else {
            return rel;
        };
        let own = rel.output().into_iter();
        let mut exprs: Vec<_> = own.map(|(id, ty)| (id, Expr::Col { id, ty })).collect();
        exprs.push((mark, super::record::known(true)));
        Rel::Project {
            input: Box::new(rel),
            exprs,
        }
    }

    pub(super) fn join(&mut self, j: &JoinExpr) -> SqlResult<(Rel, Vec<Item>)> {
        let empty = Node::default();
        let (left, mut litems) = self.bind_from_item(j.larg.as_deref().unwrap_or(&empty))?;
        let kind = match JoinType::try_from(j.jointype) {
            Ok(JoinType::JoinInner) => JoinKind::Inner,
            Ok(JoinType::JoinLeft) => JoinKind::Left,
            Ok(JoinType::JoinRight) => JoinKind::Right,
            Ok(JoinType::JoinFull) => JoinKind::Full,
            _ => return Err(SqlError::unsupported("this join type")),
        };
        // The right side sees the left only as a function's LATERAL reference, and then only
        // across an inner or left join (Postgres's lateral_ok).
        let rarg = j.rarg.as_deref().unwrap_or(&empty);
        let ok = matches!(kind, JoinKind::Inner | JoinKind::Left);
        let hidden = self.scope().hidden.len();
        let seen = litems.iter().map(|i| (i.clone(), ok));
        self.scope().hidden.extend(seen);
        let bound = self.bind_from_item(rarg);
        self.scope().hidden.truncate(hidden);
        let (right, mut ritems) = bound?;
        let (left, right) = (
            match matches!(kind, JoinKind::Right | JoinKind::Full) {
                true => self.nullable(left, &mut litems),
                false => left,
            },
            match matches!(kind, JoinKind::Left | JoinKind::Full) {
                true => self.nullable(right, &mut ritems),
                false => right,
            },
        );
        for it in ritems.iter().filter(|i| i.rel_visible) {
            if litems.iter().any(|o| o.rel_visible && o.name == it.name) {
                let name = it.name.clone().unwrap_or_default();
                return Err(SqlError::new(
                    SqlState::DUPLICATE_ALIAS,
                    format!("table name \"{name}\" specified more than once"),
                ));
            }
        }
        let lcols: Vec<ScopeCol> = visible_cols(&litems);
        let rcols: Vec<ScopeCol> = visible_cols(&ritems);
        let mut using: Vec<String> = j
            .using_clause
            .iter()
            .filter_map(string)
            .map(str::to_string)
            .collect();
        if j.is_natural {
            using = lcols
                .iter()
                .filter(|l| !l.name.is_empty() && rcols.iter().any(|r| r.name == l.name))
                .map(|l| l.name.to_string())
                .collect();
        }
        let mut on: Option<Expr> = None;
        let mut cols: Vec<ScopeCol> = Vec::new();
        let mut merged: Vec<(ColId, Expr)> = Vec::new();
        let mut drawn = Vec::new();
        if j.is_natural || !j.using_clause.is_empty() {
            let mut conds = Vec::new();
            let mut pairs = Vec::with_capacity(using.len());
            for (i, name) in using.iter().enumerate() {
                if using[..i].contains(name) {
                    return Err(SqlError::new(
                        SqlState::DUPLICATE_COLUMN,
                        format!("column name \"{name}\" appears more than once in USING clause"),
                    ));
                }
                let find = |cs: &[ScopeCol], side: &str| -> SqlResult<ScopeCol> {
                    let mut m = cs.iter().filter(|c| *c.name == **name);
                    let first = m.next().cloned().ok_or_else(|| {
                        SqlError::new(
                            SqlState::UNDEFINED_COLUMN,
                            format!("column \"{name}\" specified in USING clause does not exist in {side} table"),
                        )
                    })?;
                    if m.next().is_some() {
                        return Err(SqlError::new(
                            SqlState::AMBIGUOUS_COLUMN,
                            format!(
                                "common column name \"{name}\" appears more than once in {side} table"
                            ),
                        ));
                    }
                    Ok(first)
                };
                pairs.push((find(&lcols, "left")?, find(&rcols, "right")?));
            }
            // transformJoinUsingClause finds every column, then builds every equality.
            for (l, r) in &pairs {
                self.note_column(l.id);
                self.note_column(r.id);
                let le = Expr::Col { id: l.id, ty: l.ty };
                let re = Expr::Col { id: r.id, ty: r.ty };
                conds.push(self.make_op("=", Some(le), re, -1)?);
            }
            // Then buildMergedJoinVar per column: the merged column has the common type and
            // modifier, and the side it shows is coerced to it when either differs.
            for (l, r) in pairs {
                let le = Expr::Col { id: l.id, ty: l.ty };
                let re = Expr::Col { id: r.id, ty: r.ty };
                let ty = self.common_type(&[le, re], &[], "JOIN/USING")?;
                // buildMergedJoinVar: a right join shows its right column; an inner join
                // prefers whichever side needs no coercion, the left when both do or neither.
                let (left, right) = (l.id, r.id);
                let either = match kind {
                    // A full join's row may have either.
                    JoinKind::Full => Some(self.either_join_col([&l, &r], ty)?),
                    _ => None,
                };
                let mut shown = match kind {
                    JoinKind::Right => r,
                    JoinKind::Inner if l.ty != ty && r.ty == ty => r,
                    _ => l,
                };
                let made = match either {
                    None => self.merged_join_col(&shown, ty)?,
                    made => made,
                };
                if let Some((id, e)) = made {
                    merged.push((id, e));
                    shown = ScopeCol {
                        name: shown.name,
                        id,
                        ty,
                    };
                }
                if self.drawing.is_some() {
                    drawn.push(super::drawn::Merged {
                        left,
                        right,
                        shown: shown.id,
                        name: shown.name.to_string(),
                    });
                }
                cols.push(shown);
            }
            on = match conds.len() {
                0 => None,
                1 => conds.pop(),
                _ => Some(Expr::And(conds)),
            };
            cols.extend(
                lcols
                    .into_iter()
                    .filter(|c| !using.iter().any(|u| **u == *c.name)),
            );
            cols.extend(
                rcols
                    .into_iter()
                    .filter(|c| !using.iter().any(|u| **u == *c.name)),
            );
        } else {
            if let Some(q) = j.quals.as_deref() {
                // ON sees the two sides only (and outer query levels).
                let mut scope_items: Vec<Item> = litems.clone();
                scope_items.extend(ritems.iter().cloned());
                let saved_items = std::mem::replace(&mut self.scope().items, scope_items);
                // transformJoinOnClause swaps the namespace: earlier FROM items are out of it.
                let saved_hidden = self.scope().hidden.clone();
                for h in &mut self.scope().hidden {
                    h.1 = false;
                }
                let saved = self.clause;
                self.clause = Clause::JoinOn;
                let r = self
                    .expr(q)
                    .and_then(|e| self.coerce_boolean(e, "JOIN/ON", super::location(q)));
                self.clause = saved;
                self.scope().items = saved_items;
                self.scope().hidden = saved_hidden;
                on = Some(r?);
            } else if kind != JoinKind::Inner {
                return Err(SqlError::new(
                    SqlState::SYNTAX_ERROR,
                    "join requires ON or USING",
                ));
            }
            cols.extend(lcols);
            cols.extend(rcols);
        }
        for it in litems.iter_mut().chain(ritems.iter_mut()) {
            it.cols_visible = false;
            if j.alias.is_some() {
                it.rel_visible = false;
            }
        }
        let alias = j.alias.as_ref().map(|a| a.aliasname.clone());
        let names = self.alias_names(
            cols.iter().map(|c| c.name.clone()).collect(),
            j.alias.as_ref(),
            "join expression",
        )?;
        for (c, n) in cols.iter_mut().zip(names) {
            c.name = n;
        }
        let mut items = litems;
        items.extend(ritems);
        // `USING (..) AS x` names the merged columns alone (join_using_alias); an alias of
        // the whole join hides it.
        if let Some(a) = j.join_using_alias.as_ref().filter(|_| j.alias.is_none()) {
            if items
                .iter()
                .any(|o| o.rel_visible && o.name.as_deref() == Some(a.aliasname.as_str()))
            {
                return Err(SqlError::new(
                    SqlState::DUPLICATE_ALIAS,
                    format!("table name \"{}\" specified more than once", a.aliasname),
                ));
            }
            items.push(Item {
                name: Some(a.aliasname.clone()),
                table: None,
                schema: None,
                table_schema: None,
                cols: cols[..using.len().min(cols.len())].to_vec(),
                rel_visible: true,
                scalar: false,
                cols_visible: false,
                join: true,
                whole: super::Whole {
                    of: super::Of::Using,
                    ..super::Whole::default()
                },
            });
        }
        items.push(Item {
            rel_visible: alias.is_some(),
            scalar: false,
            name: alias,
            table: None,
            schema: None,
            table_schema: None,
            cols,
            cols_visible: true,
            join: true,
            whole: super::Whole::default(),
        });
        let using = j.join_using_alias.as_ref();
        let name = (j.alias.as_ref().or(using)).map(|a| a.aliasname.as_str());
        self.entry(name, Kind::Join);
        self.draw_join(j, kind, drawn, on.as_ref());
        let mut rel = super::lateral::beside(kind, left, right, on)?;
        if !merged.is_empty() {
            let mut exprs: Vec<(ColId, Expr)> = rel
                .output()
                .into_iter()
                .map(|(id, ty)| (id, Expr::Col { id, ty }))
                .collect();
            exprs.extend(merged);
            rel = Rel::Project {
                input: Box::new(rel),
                exprs,
            };
        }
        Ok((rel, items))
    }
}
