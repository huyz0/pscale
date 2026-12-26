//! What a plan is said to cost, by Postgres's formulas (`costsize.c`) and default settings. The planner
//! does not go by it: it is for the reader, and for tools that will not do without.

use std::collections::BTreeMap;
use std::sync::Arc;

use pscale_exec::expr::{BinaryOp, Expr as X, UnaryOp};
use pscale_exec::plan::{SetCall, TableRef};
use pscale_exec::sets::SetFunc;
use pscale_exec::types::{Datum, Field, SqlType, TypeKind};

use crate::catalog::TableDef;

/// `seq_page_cost`, `random_page_cost`, `cpu_tuple_cost`, `cpu_index_tuple_cost`, `cpu_operator_cost`.
const PAGE: f64 = 1.0;
const RANDOM_PAGE: f64 = 4.0;
const TUPLE: f64 = 0.01;
const INDEX_TUPLE: f64 = 0.005;
const OPERATOR: f64 = 0.0025;
/// A page's bytes, and those of a row beside its values.
const PAGE_BYTES: f64 = 8168.0;
const ROW_BYTES: f64 = 28.0;
/// The rows of a table of which nothing is known, and the distinct values of a column.
const ROWS: f64 = 1000.0;
const DISTINCT: f64 = 200.0;

/// `(cost=startup..total rows=rows width=width)`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Cost {
    pub startup: f64,
    pub total: f64,
    pub rows: f64,
    pub width: f64,
}

/// The tables of a plan and the rows they have.
pub(super) type Tables = BTreeMap<u64, (Arc<TableDef>, Option<f64>)>;

fn rows_of(tables: &Tables, table: &TableRef) -> f64 {
    let known = tables.get(&table.id).and_then(|t| t.1);
    known.filter(|n| *n >= 0.0).unwrap_or(ROWS)
}

/// A column's distinct values among `rows`.
fn distinct(tables: &Tables, table: &TableRef, column: usize, rows: f64) -> f64 {
    if table.primary_key == [column] {
        return rows.max(1.0);
    }
    let def = tables.get(&table.id).map(|t| &t.0);
    let column = def.and_then(|d| d.columns.get(column));
    match column.and_then(|c| c.stats.as_ref()).map(|s| s.n_distinct) {
        Some(n) if n < 0.0 => (-n * rows).max(1.0),
        Some(n) if n > 0.0 => n,
        _ => DISTINCT.min(rows).max(1.0),
    }
}

/// The part of the rows of `table` that `e` keeps.
fn selectivity(tables: &Tables, table: Option<&TableRef>, rows: f64, e: &X) -> f64 {
    let of = |e: &X| selectivity(tables, table, rows, e);
    match e {
        X::And(es) => es.iter().map(of).product(),
        X::Or(es) => 1.0 - es.iter().map(|e| 1.0 - of(e)).product::<f64>(),
        X::Unary { op, arg } => match op {
            UnaryOp::Not => 1.0 - of(arg),
            UnaryOp::IsNull => 0.005,
            UnaryOp::IsNotNull => 0.995,
            _ => 0.5,
        },
        X::Binary { op, left, right } => match (op, &**left, &**right) {
            (BinaryOp::Eq, X::Column(c), _) | (BinaryOp::Eq, _, X::Column(c)) => {
                table.map_or(0.005, |t| 1.0 / distinct(tables, t, *c, rows))
            }
            (BinaryOp::Eq, ..) => 0.005,
            (BinaryOp::Ne, ..) => 0.995,
            (BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge, ..) => 1.0 / 3.0,
            (BinaryOp::Like | BinaryOp::ILike, ..) => 0.005,
            _ => 0.5,
        },
        X::InList { list, .. } => (0.005 * list.len() as f64).min(1.0),
        X::Literal { value, .. } if value.is_null() => 0.0,
        _ => 0.5,
    }
}

/// The rows that a call gives for one.
pub(super) fn set_rows(s: &SetCall) -> f64 {
    let number = |e: &X| match e {
        X::Literal { value, .. } => match value {
            Datum::Int4(n) => Some(f64::from(*n)),
            Datum::Int8(n) => Some(*n as f64),
            _ => None,
        },
        _ => None,
    };
    match (s.func, &s.args[..]) {
        (SetFunc::Row, _) => 1.0,
        (SetFunc::Series(_), [from, to]) => match (number(from), number(to)) {
            (Some(from), Some(to)) => (to - from + 1.0).max(1.0),
            _ => ROWS,
        },
        (SetFunc::Unnest, _) => 10.0,
        (SetFunc::Members(_) | SetFunc::Records(_), _) => 100.0,
        _ => ROWS,
    }
}

/// `clamp_row_est`.
fn clamp(rows: f64) -> f64 {
    rows.round().max(1.0)
}

fn pages(table: &TableRef, rows: f64) -> f64 {
    (rows * (width(&table.columns) + ROW_BYTES) / PAGE_BYTES).ceil()
}

impl Cost {
    /// Rows made of nothing.
    pub(super) fn values(rows: usize) -> Cost {
        let rows = rows as f64;
        Cost {
            total: TUPLE * rows,
            rows,
            ..Cost::default()
        }
    }

    pub(super) fn scan(tables: &Tables, table: &TableRef, tests: &[X]) -> Cost {
        let rows = rows_of(tables, table);
        let kept: f64 = tests
            .iter()
            .map(|e| selectivity(tables, Some(table), rows, e))
            .product();
        Cost {
            total: pages(table, rows) * PAGE + rows * (TUPLE + OPERATOR * tests.len() as f64),
            rows: clamp(rows * kept),
            ..Cost::default()
        }
    }

    /// Rows found by an index that `found` are tests of; `one` at most.
    pub(super) fn index(
        tables: &Tables,
        (table, one): (&TableRef, bool),
        found: &[X],
        tests: &[X],
    ) -> Cost {
        let rows = rows_of(tables, table);
        let part = |es: &[X]| -> f64 {
            es.iter()
                .map(|e| selectivity(tables, Some(table), rows, e))
                .product()
        };
        let read = if one { 1.0 } else { clamp(rows * part(found)) };
        let descent = 0.005 * rows.max(2.0).log2().ceil() * OPERATOR + 0.15;
        let read_pages = 1.0 + read.min(pages(table, rows));
        Cost {
            startup: descent,
            total: descent
                + RANDOM_PAGE * read_pages
                + read * (TUPLE + INDEX_TUPLE + OPERATOR * (found.len() + tests.len()) as f64),
            rows: clamp(read * part(tests)),
            ..Cost::default()
        }
    }

    /// Its rows that `tests` keep.
    pub(super) fn filtered(self, tests: usize) -> Cost {
        Cost {
            total: self.total + self.rows * OPERATOR * tests as f64,
            rows: clamp(self.rows * 0.5f64.powi(tests as i32)),
            ..self
        }
    }

    /// The rows of each of `all`.
    pub(super) fn one_after_another(all: impl Iterator<Item = Cost>) -> Cost {
        let mut sum: Option<Cost> = None;
        for c in all {
            sum = Some(match sum {
                None => c,
                Some(s) => Cost {
                    total: s.total + c.total,
                    rows: s.rows + c.rows,
                    ..s
                },
            });
        }
        sum.unwrap_or_default()
    }

    /// Reading its rows where they are kept, `times` over (`cost_ctescan`).
    pub(super) fn kept(self, times: f64) -> Cost {
        let rows = clamp(self.rows * times);
        Cost {
            total: 2.0 * TUPLE * rows,
            rows,
            ..Cost::default()
        }
    }

    /// Its rows and those of ten steps like `step` (`cost_recursive_union`).
    pub(super) fn repeated(self, step: Cost) -> Cost {
        let rows = self.rows + 10.0 * step.rows;
        Cost {
            total: self.total + 10.0 * step.total + TUPLE * rows,
            rows,
            ..self
        }
    }

    /// Its rows, each beside those of a subquery that runs for it.
    pub(super) fn for_each(self, each: Cost) -> Cost {
        let rows = clamp(self.rows * each.rows);
        Cost {
            startup: self.startup + each.startup,
            total: self.total + self.rows * each.total + rows * TUPLE,
            rows,
            width: 0.0,
        }
    }

    /// Its rows with `made` values computed for each.
    pub(super) fn projected(self, made: usize) -> Cost {
        Cost {
            total: self.total + self.rows * OPERATOR * made as f64,
            ..self
        }
    }

    pub(super) fn times(self, each: f64) -> Cost {
        let rows = clamp(self.rows * each);
        Cost {
            total: self.total + rows * TUPLE,
            rows,
            ..self
        }
    }

    pub(super) fn sorted(self) -> Cost {
        let n = self.rows.max(2.0);
        let startup = self.total + 2.0 * OPERATOR * n * n.log2();
        Cost {
            startup,
            total: startup + OPERATOR * self.rows,
            ..self
        }
    }

    /// Window functions over rows in partitions and order by `keys` columns (`cost_windowagg`).
    pub(super) fn windowed(self, keys: usize, functions: usize) -> Cost {
        let each = OPERATOR * (keys + functions) as f64 + TUPLE;
        Cost {
            total: self.total + self.rows * each,
            ..self
        }
    }

    /// The first of each stretch of rows equal in `keys` columns (`create_unique_path`).
    pub(super) fn unique(self, keys: usize) -> Cost {
        Cost {
            total: self.total + self.rows * OPERATOR * keys as f64,
            rows: clamp(self.rows.min(DISTINCT)),
            ..self
        }
    }

    pub(super) fn grouped(self, keys: usize, aggregates: usize) -> Cost {
        let startup = self.total + self.rows * OPERATOR * (keys + aggregates) as f64;
        let rows = match keys {
            0 => 1.0,
            _ => clamp(self.rows.min(DISTINCT)),
        };
        Cost {
            startup,
            total: startup + rows * TUPLE,
            rows,
            ..self
        }
    }

    /// `adjust_limit_rows_costs`.
    pub(super) fn limited(self, limit: Option<f64>, offset: Option<f64>) -> Cost {
        let per_row = (self.total - self.startup) / self.rows.max(1.0);
        let skipped = offset.unwrap_or(0.0).clamp(0.0, self.rows);
        let left = self.rows - skipped;
        let rows = limit.map_or(left, |l| l.clamp(0.0, left));
        let startup = self.startup + per_row * skipped;
        Cost {
            startup,
            total: startup + per_row * rows,
            rows: clamp(rows),
            ..self
        }
    }

    /// The lookups of `keys` keys, `self` each, where reading all of the table costs `whole`.
    pub(super) fn asked(self, keys: f64, whole: Cost) -> Cost {
        Cost {
            total: (self.total * keys.max(1.0)).min(whole.total),
            ..whole
        }
    }

    /// A join of `self` with `inner`, which gives `rows`.
    pub(super) fn joined(self, inner: Cost, keys: usize, tests: usize, rows: f64) -> Cost {
        let pairs = self.rows * inner.rows;
        let hashed = keys > 0;
        let compared = if hashed {
            (self.rows + inner.rows) * OPERATOR * keys as f64
        } else {
            pairs * OPERATOR * tests.max(1) as f64
        };
        let rows = clamp(rows);
        Cost {
            startup: self.startup + if hashed { inner.total } else { inner.startup },
            total: self.total + inner.total + compared + rows * TUPLE,
            rows,
            width: 0.0,
        }
    }
}

/// The most bytes of a value of a type with a length, its header's among them (`type_maximum_size`).
fn longest(kind: TypeKind, ty: SqlType) -> Option<i32> {
    let of = |n: i32| (n >= 0).then_some(n);
    match kind {
        TypeKind::Varchar | TypeKind::Bpchar => of(ty.typmod - 4)?.checked_mul(4)?.checked_add(4),
        // Four digits take two bytes.
        TypeKind::Numeric => ty.precision_scale().map(|(p, _)| 8 + (p + 6) / 4 * 2),
        TypeKind::Bit | TypeKind::Varbit => of(ty.typmod)?.checked_add(7).map(|n| n / 8 + 8),
        _ => None,
    }
}

/// The mean bytes of a row of `fields` (`get_typavgwidth`).
pub(super) fn width(fields: &[Field]) -> f64 {
    let one = |f: &Field| {
        let kind = f.ty.kind;
        if kind.typlen() > 0 {
            return f64::from(kind.typlen());
        }
        // A character may take four bytes, and BPCHAR always has all of its.
        let most = longest(kind, f.ty);
        f64::from(match most {
            Some(n) if kind == TypeKind::Bpchar || n <= 32 => n,
            Some(n) if n < 1000 => 32 + (n - 32) / 2,
            Some(_) => 516,
            None => 32,
        })
    };
    // The sum of none would be -0.
    fields.iter().map(one).fold(0.0, |all, w| all + w)
}

/// The number that a `LIMIT` or an `OFFSET` is, if it is a constant.
pub(super) fn value(e: Option<&X>) -> Option<f64> {
    match e? {
        X::Literal {
            value: Datum::Int8(n),
            ..
        } => Some(*n as f64),
        _ => None,
    }
}

#[cfg(test)]
#[path = "cost_tests.rs"]
mod tests;
