//! `ON CONFLICT` (`transformOnConflictClause`).

use std::sync::Arc;

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{
    ColumnRef, InferClause, Node, OnConflictAction, OnConflictClause, SortByDir, SortByNulls,
    String as Name,
};

use super::{Binder, Clause, Statement, inner, location};
use crate::catalog::{ColumnDef, Constraint, TableDef};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{ColId, Expr, Rel};
use crate::plan::program::MET_ROWS;
use crate::types::{INT4, SqlType};

/// What an `INSERT` does with a row that another is in the way of.
#[derive(Clone, Debug, PartialEq)]
pub struct Conflict {
    /// The keys that count: a row that has another's in any of them is not inserted.
    pub arbiters: Arbiters,
    /// `DO UPDATE`.
    pub update: Option<DoUpdate>,
}

/// The keys that decide a [`Conflict`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Arbiters {
    /// All of the table.
    All,
    /// Those of just these columns, which must exist.
    Of(Vec<usize>),
    /// None: what was named instead has no index.
    NoIndex,
}

/// The `UPDATE` of a row that is in the way.
#[derive(Clone, Debug, PartialEq)]
pub struct DoUpdate {
    /// Which of the statement's rows met it: `int4`, a column of `update`'s source.
    pub place: ColId,
    /// The columns of the row that was to be inserted, `excluded`, likewise.
    pub excluded: Vec<ColId>,
    /// The `UPDATE`, whose source reads [`MET_ROWS`]: the row in the way, `place`, and `excluded`.
    pub update: Box<Statement>,
}

impl DoUpdate {
    /// The columns behind the table's.
    pub(crate) fn beside(&self) -> impl Iterator<Item = ColId> {
        [self.place]
            .into_iter()
            .chain(self.excluded.iter().copied())
    }
}

impl Binder<'_> {
    /// `ON CONFLICT` of an `INSERT` into `table`, which is alone in scope as `alias`: `ids` are the
    /// columns of the row that is there already.
    pub(super) fn on_conflict(
        &mut self,
        c: &OnConflictClause,
        (table, ids, alias): (&Arc<TableDef>, &[ColId], &str),
    ) -> SqlResult<Conflict> {
        let updates = c.action() == OnConflictAction::OnconflictUpdate;
        if updates && c.infer.is_none() {
            let e = "ON CONFLICT DO UPDATE requires inference specification or constraint name";
            return Err(self
                .err_at(SqlState::SYNTAX_ERROR, e, c.location)
                .with_hint("For example, ON CONFLICT (column_name)."));
        }
        let arbiters = match &c.infer {
            Some(i) => self.arbiters(i, (table, ids))?,
            None => Arbiters::All,
        };
        if !updates {
            return Ok(Conflict {
                arbiters,
                update: None,
            });
        }
        let excluded: Vec<ColId> = (table.columns.iter())
            .map(|c| self.new_col("excluded", &c.name))
            .collect();
        let item = Self::written_item(table, &excluded, "excluded", false);
        self.scope().items.push(item);
        let set = self.assignments((table, ids, alias), &c.target_list)?;
        self.set_given(table, set.given.into_iter());
        let assignments = set.all;
        self.clause = Clause::Where;
        let pred = match c.where_clause.as_deref() {
            Some(w) => {
                let e = self.expr(w)?;
                Some(self.coerce_boolean(e, "WHERE", location(w))?)
            }
            None => None,
        };
        self.clause = Clause::Other;
        // `RETURNING` cannot read it.
        let gone = self.scope().items.pop().map(|i| (i, false));
        self.scope().hidden.extend(gone);
        let place = self.new_col("", "");
        let of = |c: &ColumnDef| ColumnDef {
            not_null: false,
            ..c.clone()
        };
        let mut columns = table.columns.clone();
        columns.push(ColumnDef {
            name: "".into(),
            ty: SqlType::new(INT4),
            not_null: true,
            old_nulls: false,
            default: None,
            identity: None,
            stats: None,
        });
        columns.extend(table.columns.iter().map(of));
        let met = TableDef {
            id: MET_ROWS,
            columns,
            primary_key: None,
            indexes: Vec::new(),
            searches: Vec::new(),
            checks: Vec::new(),
            rows: Some(1.0),
            ..(**table).clone()
        };
        let mut source = Rel::Scan {
            table: Arc::new(met),
            cols: (ids.iter().copied())
                .chain([place])
                .chain(excluded.iter().copied())
                .collect(),
        };
        if let Some(pred) = pred {
            source = Rel::Filter {
                input: Box::new(source),
                pred,
            };
        }
        let row: Vec<ColId> = (table.columns.iter())
            .map(|c| self.new_col(alias, &c.name))
            .collect();
        let check = self.checks(table, &row, Vec::new())?;
        Ok(Conflict {
            arbiters,
            update: Some(DoUpdate {
                place,
                excluded,
                update: Box::new(Statement::Update {
                    table: Arc::clone(table),
                    source,
                    cols: ids.to_vec(),
                    assignments,
                    returning: Vec::new(),
                    row,
                    check,
                    options: Vec::new(),
                    merge: None,
                }),
            }),
        })
    }

    /// `transformOnConflictArbiter`, `resolve_unique_index_expr`.
    fn arbiters(
        &mut self,
        i: &InferClause,
        (table, ids): (&TableDef, &[ColId]),
    ) -> SqlResult<Arbiters> {
        if !i.conname.is_empty() {
            return match self.catalog.constraint(table, &i.conname) {
                Some(Constraint::Key(columns)) => Ok(Arbiters::Of(columns)),
                Some(Constraint::Other) => Ok(Arbiters::NoIndex),
                None => Err(SqlError::new(
                    SqlState::UNDEFINED_OBJECT,
                    format!(
                        "constraint \"{}\" for table \"{}\" does not exist",
                        i.conname, table.name
                    ),
                )),
            };
        }
        let mut columns = Vec::new();
        let mut computed = false;
        for n in &i.index_elems {
            let Some(N::IndexElem(e)) = inner(n) else {
                continue;
            };
            let plain = [SortByDir::Undefined, SortByDir::SortbyDefault].contains(&e.ordering());
            let usual = [SortByNulls::Undefined, SortByNulls::SortbyNullsDefault];
            if !plain || !usual.contains(&e.nulls_ordering()) {
                let what = if plain {
                    "NULLS FIRST/LAST"
                } else {
                    "ASC/DESC"
                };
                return Err(self.err_at(
                    SqlState::INVALID_COLUMN_REFERENCE,
                    format!("{what} is not allowed in ON CONFLICT clause"),
                    i.location,
                ));
            }
            let named = Node {
                node: Some(N::ColumnRef(ColumnRef {
                    fields: vec![Node {
                        node: Some(N::String(Name {
                            sval: e.name.clone(),
                        })),
                    }],
                    location: i.location,
                })),
            };
            let of = e.expr.as_deref().unwrap_or(&named);
            self.clause = Clause::IndexExpression;
            let bound = self.expr(of)?;
            self.clause = Clause::Other;
            if !e.collation.is_empty() || !e.opclass.is_empty() {
                let what = "a collation or an operator class in ON CONFLICT";
                return Err(SqlError::unsupported(what));
            }
            match bound {
                Expr::Col { id, .. } => {
                    columns.extend(ids.iter().position(|c| *c == id));
                }
                // No index is of an expression.
                _ => computed = true,
            }
        }
        if let Some(w) = i.where_clause.as_deref() {
            // Of an index that is not partial it asks nothing.
            self.clause = Clause::IndexPredicate;
            self.expr(w)?;
            self.clause = Clause::Other;
        }
        columns.sort_unstable();
        columns.dedup();
        Ok(Arbiters::Of(match computed {
            true => Vec::new(),
            false => columns,
        }))
    }
}
