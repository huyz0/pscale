//! Building the physical plan from the logical one, node by node: each node's columns are
//! laid out by ordinal, and its expressions are lowered over its input's layout.

use pscale_exec::expr::{AggExpr, AggFunc, Expr as X};
use pscale_exec::plan::{IndexRef, JoinKind as XJoin, PhysicalPlan as P, SetCall, TableRef};
use pscale_exec::types::Field;

use super::lower::{Lowerer, agg_func, ty};
use crate::bind::names::Names;
use crate::catalog::TableDef;
use crate::error::{SqlError, SqlResult};
use crate::ir::{ColId, JoinKind, Rel};

/// A built node and the ids of its output columns, by ordinal.
pub(crate) struct Built {
    pub plan: P,
    pub layout: Vec<ColId>,
}

/// The executor's reference to a table.
pub fn table_ref(t: &TableDef) -> SqlResult<TableRef> {
    Ok(TableRef {
        alias: None,
        id: u64::from(t.id),
        name: t.name.clone(),
        columns: t
            .columns
            .iter()
            .map(|c| Ok(Field::new(c.name.to_string(), ty(c.ty)?, !c.not_null)))
            .collect::<SqlResult<_>>()?,
        primary_key: t.primary_key.clone().unwrap_or_default(),
    })
}

/// [`table_ref`] with the alias by which `names` have its columns `cols`.
pub(super) fn named_ref(
    t: &TableDef,
    cols: &[ColId],
    names: Option<&Names>,
) -> SqlResult<TableRef> {
    let alias = names.zip(cols.first()).map(|(n, c)| n.get(*c).0);
    Ok(TableRef {
        alias: alias.filter(|a| *a != t.name).map(str::to_string),
        ..table_ref(t)?
    })
}

/// Builds plans.
#[derive(Default)]
pub(crate) struct Builder<'a> {
    /// The names of columns, for `EXPLAIN`.
    pub names: Option<&'a Names>,
    /// The indexes of every table scanned.
    pub indexes: super::paths::Indexes,
    /// Those over their vectors, and over their words.
    pub near: super::nearest::Near,
    pub words: super::matching::Words,
    /// The columns the statement reads; a scan produces only these. Empty: all.
    pub needed: std::collections::BTreeSet<ColId>,
    /// Those read other than as arguments of calls that give rows.
    pub beside_sets: std::collections::BTreeSet<ColId>,
    /// Those that such calls read of the rows of calls below them.
    pub above: Vec<ColId>,
}

/// `c<id>`, written without the formatting machinery (a projection names every column).
pub(super) fn name(id: ColId) -> String {
    let mut digits = [0u8; 10];
    let mut n = id;
    let mut i = digits.len();
    loop {
        i -= 1;
        digits[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    let mut s = String::with_capacity(1 + digits.len() - i);
    s.push('c');
    for &d in &digits[i..] {
        s.push(char::from(d));
    }
    s
}

impl Builder<'_> {
    /// Builds `rel`.
    pub(crate) fn rel(&mut self, rel: &Rel) -> SqlResult<Built> {
        Ok(match rel {
            Rel::Scan { table, cols } => self.scan(table, cols, None)?,
            Rel::Values { rows, cols } => {
                let low = Lowerer { layout: &[] };
                Built {
                    plan: P::Values {
                        schema: cols
                            .iter()
                            .map(|(id, t)| Ok(Field::new(name(*id), ty(*t)?, true)))
                            .collect::<SqlResult<_>>()?,
                        rows: rows
                            .iter()
                            .map(|r| r.iter().map(|e| low.expr(e)).collect())
                            .collect::<SqlResult<_>>()?,
                    },
                    layout: cols.iter().map(|(id, _)| *id).collect(),
                }
            }
            Rel::Filter { input, pred } if matches!(input.as_ref(), Rel::Scan { .. }) => {
                let Rel::Scan { table, cols } = input.as_ref() else {
                    unreachable!("matched above")
                };
                self.scan(table, cols, Some(pred))?
            }
            Rel::Filter { input, pred } => {
                let mut b = self.rel(input)?;
                let p = Lowerer { layout: &b.layout }.expr(pred)?;
                b.plan = P::Filter {
                    input: Box::new(b.plan),
                    predicate: p,
                };
                b
            }
            Rel::Project { input, exprs } => {
                let b = self.rel(input)?;
                let low = Lowerer { layout: &b.layout };
                Built {
                    plan: P::Project {
                        input: Box::new(b.plan),
                        exprs: exprs
                            .iter()
                            .map(|(id, e)| Ok((low.expr(e)?, name(*id))))
                            .collect::<SqlResult<_>>()?,
                    },
                    layout: exprs.iter().map(|(id, _)| *id).collect(),
                }
            }
            Rel::Expand {
                input,
                sets,
                ordinality,
                outer,
                on,
            } => {
                let above = self.above.len();
                for a in sets.iter().flat_map(|s| &s.args) {
                    a.columns(&mut self.above);
                }
                let b = self.rel(input)?;
                self.above.truncate(above);
                let low = Lowerer { layout: &b.layout };
                // An array repeated beside each of its elements would be copied as often.
                let read = |id: &ColId| self.beside_sets.contains(id) || self.above.contains(id);
                let carry: Vec<usize> = (0..b.layout.len())
                    .filter(|&i| read(&b.layout[i]))
                    .collect();
                let calls = sets.iter().map(|s| {
                    let cols = s.cols.iter();
                    Ok(SetCall {
                        func: s.func,
                        args: s
                            .args
                            .iter()
                            .map(|a| low.expr(a))
                            .collect::<SqlResult<_>>()?,
                        cols: cols
                            .map(|(id, t)| Ok(Field::new(name(*id), ty(*t)?, true)))
                            .collect::<SqlResult<_>>()?,
                    })
                });
                let calls = calls.collect::<SqlResult<_>>()?;
                let given = sets.iter().flat_map(|s| s.cols.iter().map(|(id, _)| *id));
                let layout: Vec<ColId> = (carry.iter().map(|&i| b.layout[i]))
                    .chain(given)
                    .chain(*ordinality)
                    .collect();
                let on = on.as_ref().map(|e| Lowerer { layout: &layout }.expr(e));
                Built {
                    plan: P::Expand {
                        input: Box::new(b.plan),
                        carry,
                        sets: calls,
                        ordinality: ordinality.map(name),
                        outer: *outer,
                        on: on.transpose()?,
                    },
                    layout,
                }
            }
            Rel::Join {
                kind,
                left,
                right,
                on,
            } => self.join(*kind, left, right, on.as_ref())?,
            Rel::Append { inputs, cols, .. } => {
                let build = |i: &Rel| {
                    let ids: Vec<ColId> = i.output().iter().map(|(id, _)| *id).collect();
                    super::reorder(self.rel(i)?, &ids)
                };
                Built {
                    plan: P::Append {
                        inputs: inputs.iter().map(build).collect::<SqlResult<_>>()?,
                        schema: cols
                            .iter()
                            .map(|(id, t)| Ok(Field::new(name(*id), ty(*t)?, true)))
                            .collect::<SqlResult<_>>()?,
                    },
                    layout: cols.iter().map(|(id, _)| *id).collect(),
                }
            }
            Rel::Common(c) => {
                let read = c.cols.iter().zip(&c.from);
                let read = read.filter(|(_, from)| self.reads(**from));
                let cols: Vec<_> = read.map(|(c, _)| *c).collect();
                let first = self.names.zip(c.cols.first());
                Built {
                    plan: P::Common {
                        index: c.id as usize,
                        schema: super::inits::fields(&cols)?,
                        called: first.and_then(|(names, (id, _))| {
                            let name = names.common(*id)?.to_string();
                            Some(Box::new([name, names.get(*id).0.to_string()]))
                        }),
                    },
                    layout: cols.iter().map(|(id, _)| *id).collect(),
                }
            }
            Rel::Lateral {
                input,
                index,
                args,
                outer,
                cols,
                from,
                ..
            } => {
                let b = self.rel(input)?;
                let read = cols.iter().zip(from);
                let read = read.filter(|(_, from)| self.reads(**from));
                let cols: Vec<_> = read.map(|(c, _)| *c).collect();
                Built {
                    layout: [&b.layout[..], &cols.iter().map(|c| c.0).collect::<Vec<_>>()].concat(),
                    plan: P::Lateral {
                        args: Lowerer { layout: &b.layout }.asked(args)?,
                        input: Box::new(b.plan),
                        index: *index,
                        outer: *outer,
                        schema: super::inits::fields(&cols)?,
                    },
                }
            }
            Rel::With { .. } => {
                return Err(SqlError::internal("a WITH that nothing took out"));
            }
            // `HAVING` alone makes one group, whatever the input holds:
            // Postgres does not read it (`is_degenerate_grouping`).
            Rel::Aggregate { groups, aggs, .. } if groups.is_empty() && aggs.is_empty() => self
                .rel(&Rel::Values {
                    rows: vec![Vec::new()],
                    cols: Vec::new(),
                })?,
            Rel::Aggregate {
                input,
                groups,
                aggs,
            } => {
                let b = self.rel(input)?;
                let low = Lowerer { layout: &b.layout };
                let group_by = groups
                    .iter()
                    .map(|(id, e)| Ok((low.expr(e)?, name(*id))))
                    .collect::<SqlResult<_>>()?;
                let keys: Vec<_> = groups.iter().map(|(id, _)| *id).collect();
                let over_keys = Lowerer { layout: &keys };
                let aggs_x = aggs
                    .iter()
                    .map(|(id, a)| {
                        let func = agg_func(a)?;
                        let arg = a.arg.as_ref().map(|e| low.expr(e)).transpose()?;
                        if func != AggFunc::CountStar && arg.is_none() {
                            return Err(SqlError::internal("an aggregate without its argument"));
                        }
                        Ok((
                            AggExpr {
                                func,
                                arg,
                                second: a.second.as_ref().map(|e| low.expr(e)).transpose()?,
                                distinct: a.distinct,
                                order: low.sort_keys(&a.order)?,
                                filter: a.filter.as_ref().map(|f| low.expr(f)).transpose()?,
                                direct: a
                                    .direct
                                    .iter()
                                    .map(|e| over_keys.expr(e))
                                    .collect::<SqlResult<_>>()?,
                            },
                            name(*id),
                        ))
                    })
                    .collect::<SqlResult<_>>()?;
                Built {
                    plan: P::HashAggregate {
                        input: Box::new(b.plan),
                        group_by,
                        aggs: aggs_x,
                    },
                    layout: groups
                        .iter()
                        .map(|(id, _)| *id)
                        .chain(aggs.iter().map(|(id, _)| *id))
                        .collect(),
                }
            }
            Rel::Window {
                input,
                partition,
                order,
                frame,
                calls,
            } => {
                let b = self.rel(input)?;
                let low = Lowerer { layout: &b.layout };
                let column = |e| match low.expr(e)? {
                    X::Column(i) => Ok(i),
                    _ => Err(SqlError::internal("a window partitioned by no column")),
                };
                let partition = partition.iter().map(column).collect::<SqlResult<_>>()?;
                let funcs = calls.iter().map(|(id, c)| Ok((low.window(c)?, name(*id))));
                let funcs = funcs.collect::<SqlResult<_>>()?;
                let order = low.sort_keys(order)?;
                let given = calls.iter().map(|(id, _)| *id);
                Built {
                    layout: b.layout.iter().copied().chain(given).collect(),
                    plan: P::Window {
                        input: Box::new(b.plan),
                        partition,
                        order,
                        frame: Box::new(super::lower_window::frame(frame)?),
                        calls: funcs,
                    },
                }
            }
            Rel::Sort { input, keys } => {
                let b = self.rel(input)?;
                let low = Lowerer { layout: &b.layout };
                let keys = low.sort_keys(keys)?;
                Built {
                    plan: P::Sort {
                        input: Box::new(b.plan),
                        keys,
                    },
                    layout: b.layout,
                }
            }
            Rel::Limit {
                input,
                limit,
                offset,
            } => {
                let b = self.rel(input)?;
                let low = Lowerer { layout: &[] };
                Built {
                    plan: P::Limit {
                        input: Box::new(b.plan),
                        limit: limit.as_ref().map(|e| low.expr(e)).transpose()?,
                        offset: offset.as_ref().map(|e| low.expr(e)).transpose()?,
                    },
                    layout: b.layout,
                }
            }
        })
    }

    /// Whether the statement reads column `id`.
    fn reads(&self, id: ColId) -> bool {
        self.needed.is_empty() || self.needed.contains(&id)
    }

    /// A scan of `table`'s columns `cols` producing those the statement reads, filtered by
    /// `pred` over all of them.
    fn scan(
        &mut self,
        table: &TableDef,
        cols: &[ColId],
        pred: Option<&crate::ir::Expr>,
    ) -> SqlResult<Built> {
        // The rows are kept in primary-key order: that is the index with id 0.
        let primary = table.primary_key.iter().map(|k| IndexRef {
            id: 0,
            name: format!("{}_pkey", table.name),
            columns: k.clone(),
            unique: true,
        });
        let others = table.indexes.iter().map(|i| IndexRef {
            id: u64::from(i.id),
            name: i.name.clone(),
            columns: i.columns.clone(),
            unique: i.unique,
        });
        self.indexes
            .insert(u64::from(table.id), primary.chain(others).collect());
        if !table.searches.is_empty() {
            let near = super::nearest::of(table);
            self.near.insert(u64::from(table.id), near);
            let words = super::matching::of(table);
            self.words.insert(u64::from(table.id), words);
        }
        let filter = pred.map(|p| Lowerer { layout: cols }.expr(p)).transpose()?;
        let mut projection: Vec<usize> = (0..cols.len()).filter(|&i| self.reads(cols[i])).collect();
        // A scan produces at least one column: `count(*)` still counts rows.
        if projection.is_empty() && !cols.is_empty() {
            projection.push(
                table
                    .primary_key
                    .as_ref()
                    .and_then(|k| k.first().copied())
                    .unwrap_or(0),
            );
        }
        Ok(Built {
            layout: projection.iter().map(|&i| cols[i]).collect(),
            plan: P::SeqScan {
                table: named_ref(table, cols, self.names)?,
                projection,
                filter,
            },
        })
    }

    fn join(
        &mut self,
        kind: JoinKind,
        left: &Rel,
        right: &Rel,
        on: Option<&crate::ir::Expr>,
    ) -> SqlResult<Built> {
        // A right join is the left join with its sides swapped, then put back in order.
        if kind == JoinKind::Right {
            let swapped = self.join(JoinKind::Left, right, left, on)?;
            // The swapped join lays out the right side's produced columns, then the left's.
            let left_ids: Vec<ColId> = left.output().into_iter().map(|(id, _)| id).collect();
            let (mut order, mut rest): (Vec<usize>, Vec<usize>) =
                (0..swapped.layout.len()).partition(|&i| left_ids.contains(&swapped.layout[i]));
            order.append(&mut rest);
            let layout: Vec<ColId> = order.iter().map(|&i| swapped.layout[i]).collect();
            return Ok(Built {
                plan: P::Project {
                    input: Box::new(swapped.plan),
                    exprs: order
                        .iter()
                        .map(|&i| (X::Column(i), name(swapped.layout[i])))
                        .collect(),
                },
                layout,
            });
        }
        let xkind = match kind {
            JoinKind::Inner => XJoin::Inner,
            JoinKind::Left => XJoin::Left,
            JoinKind::Semi => XJoin::Semi,
            JoinKind::Anti => XJoin::Anti,
            JoinKind::Full => return Err(SqlError::unsupported("FULL JOIN in the executor")),
            JoinKind::Right => unreachable!("handled above"),
        };
        let l = self.rel(left)?;
        let r = self.rel(right)?;
        let both: Vec<ColId> = l.layout.iter().chain(&r.layout).copied().collect();
        let predicate = on.map(|e| Lowerer { layout: &both }.expr(e)).transpose()?;
        let layout = if matches!(xkind, XJoin::Semi | XJoin::Anti) {
            l.layout
        } else {
            both
        };
        Ok(Built {
            plan: P::NestedLoopJoin {
                left: Box::new(l.plan),
                right: Box::new(r.plan),
                kind: xkind,
                predicate,
            },
            layout,
        })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn column_names_are_c_and_the_id() {
        assert_eq!(super::name(0), "c0");
        assert_eq!(super::name(7), "c7");
        assert_eq!(super::name(4_294_967_295), "c4294967295");
    }
}
