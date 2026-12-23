//! A planned statement in the form its runner wants: a query to pull rows from, and for a
//! writing statement the queries around the write. The runner owns locks and writes; everything
//! that evaluates an expression is a query for the executor.

use std::sync::Arc;

use pscale_exec::arrays::{ArrayOp, Test};
use pscale_exec::expr::{BinaryOp, Expr as X, UnaryOp};
use pscale_exec::ops::Ready;
use pscale_exec::plan::{KeyBound, KeyPart, PhysicalPlan as P, Query, TableRef};
use pscale_exec::types::{SqlType, TypeKind};

use crate::error::{SqlError, SqlResult};

/// The table id a [`Write::recheck`] query reads the one changed row under.
pub const CHANGED_ROW: u64 = u64::MAX;
/// The table id a [`Write::returning`] query reads the written rows under.
pub const WRITTEN_ROWS: u64 = u64::MAX - 1;

/// What to run.
#[derive(Clone, Debug)]
pub enum Program {
    /// Rows for the client.
    Read(Arc<Ready>),
    /// `INSERT`, `UPDATE` or `DELETE`.
    Write(Arc<Write>),
}

/// Which write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WriteKind {
    /// The source yields the new rows.
    Insert,
    /// The source yields each old row, then a new value for each of these columns.
    Update(Vec<usize>),
    /// The source yields the old rows.
    Delete,
}

/// A writing statement.
#[derive(Clone, Debug)]
pub struct Write {
    /// Which.
    pub kind: WriteKind,
    /// The table.
    pub table: TableRef,
    /// The rows: whole rows of the table, as `kind` says.
    pub source: Arc<Ready>,
    /// The same over one row alone, read from [`CHANGED_ROW`], for a row that changed after the
    /// source read it: Postgres's `EvalPlanQual`. None for an insert.
    pub recheck: Option<Arc<Ready>>,
    /// The `RETURNING` columns over the written rows, read from [`WRITTEN_ROWS`].
    pub returning: Option<Arc<Ready>>,
}

impl Program {
    /// Splits `query`.
    pub fn new(query: &Arc<Ready>) -> SqlResult<Program> {
        let with = |root: P| {
            Arc::new(Ready::new(Query {
                init: query.init.clone(),
                root,
            }))
        };
        let (kind, table, source, returning) = match &query.root {
            P::Insert {
                table,
                source,
                returning,
                ..
            } => (WriteKind::Insert, table, (**source).clone(), returning),
            P::Update {
                table,
                assignments,
                source,
                returning,
            } => {
                let source = with_values(source, table.columns.len(), assignments);
                let columns = assignments.iter().map(|(c, _)| *c).collect();
                (WriteKind::Update(columns), table, source, returning)
            }
            P::Delete {
                table,
                source,
                returning,
            } => (WriteKind::Delete, table, (**source).clone(), returning),
            _ => return Ok(Program::Read(Arc::clone(query))),
        };
        let recheck = if kind == WriteKind::Insert {
            None
        } else {
            let mut root = source.clone();
            *target(&mut root, table.id)? = P::SeqScan {
                table: TableRef {
                    id: CHANGED_ROW,
                    ..table.clone()
                },
                projection: match target(&mut source.clone(), table.id)? {
                    P::SeqScan { projection, .. }
                    | P::IndexScan { projection, .. }
                    | P::IndexProbe { projection, .. }
                    | P::PkGet { projection, .. } => std::mem::take(projection),
                    _ => Vec::new(),
                },
                filter: test_of(target(&mut source.clone(), table.id)?),
            };
            Some(with(root))
        };
        let returning = (!returning.is_empty()).then(|| {
            with(P::Project {
                input: Box::new(P::SeqScan {
                    table: TableRef {
                        id: WRITTEN_ROWS,
                        ..table.clone()
                    },
                    projection: (0..table.columns.len()).collect(),
                    filter: None,
                }),
                exprs: returning.clone(),
            })
        });
        Ok(Program::Write(Arc::new(Write {
            kind,
            table: table.clone(),
            source: with(source),
            recheck,
            returning,
        })))
    }
}

/// `source`'s `width` columns, then the assigned values.
fn with_values(source: &P, width: usize, assignments: &[(usize, X)]) -> P {
    let mut exprs: Vec<(X, String)> = (0..width).map(|i| (X::Column(i), String::new())).collect();
    exprs.extend(assignments.iter().map(|(_, e)| (e.clone(), String::new())));
    super::compose_over(source.clone(), exprs)
}

/// The scan of the table written: every node above it passes its rows through on the left.
fn target(p: &mut P, table: u64) -> SqlResult<&mut P> {
    if let P::Keyed { input, .. } = p {
        *p = (**input).clone();
    }
    match p {
        P::SeqScan { table: t, .. }
        | P::IndexScan { table: t, .. }
        | P::IndexProbe { table: t, .. }
        | P::PkGet { table: t, .. }
            if t.id == table =>
        {
            Ok(p)
        }
        P::Filter { input, .. } | P::Project { input, .. } => target(input, table),
        P::HashJoin { left, .. } | P::NestedLoopJoin { left, .. } => target(left, table),
        // A condition that is never true leaves no scan.
        P::Values { .. } => Ok(p),
        _ => Err(SqlError::internal("a write without a scan of its table")),
    }
}

/// The column `c` as what its key is compared with: a `cidr` as an `inet`.
fn key_column(table: &TableRef, c: usize, key: &X) -> X {
    let inet = SqlType::of(TypeKind::Inet);
    let of = table.columns.get(c).map(|f| f.ty.kind);
    match (of, key.ty(&[])) {
        (Some(TypeKind::Cidr), Ok(k)) if k == inet => X::Column(c).cast(inet),
        _ => X::Column(c),
    }
}

/// The test that column `c` equals what `part` says.
fn equals(table: &TableRef, c: usize, part: &KeyPart) -> X {
    match part {
        KeyPart::One(v) => key_column(table, c, v).binary(BinaryOp::Eq, v.clone()),
        KeyPart::List(vs) => X::InList {
            arg: Box::new(vs.first().map_or(X::Column(c), |v| key_column(table, c, v))),
            list: vs.clone(),
            negated: false,
        },
        KeyPart::Array(a) => X::Array {
            op: ArrayOp::Any {
                test: Test::Op(BinaryOp::Eq),
                all: false,
            },
            args: vec![array_column(table, c, a), a.clone()],
            ty: SqlType::of(TypeKind::Bool),
        },
    }
}

/// The column `c` as what the elements of `array` are compared with.
fn array_column(table: &TableRef, c: usize, array: &X) -> X {
    let element = array.ty(&[]).ok().and_then(|t| t.kind.element());
    let of = table.columns.get(c).map(|f| f.ty.kind);
    match element {
        Some(k) if Some(k) != of => X::Column(c).cast(SqlType::of(k)),
        _ => X::Column(c),
    }
}

/// Everything a scan tests of its rows: its filter and what its key or range fixes.
fn test_of(scan: &P) -> Option<X> {
    let mut all = Vec::new();
    let filter = match scan {
        P::SeqScan { filter, .. } => filter,
        P::PkGet {
            table, key, filter, ..
        } => {
            for (c, v) in table.primary_key.iter().zip(key) {
                all.push(key_column(table, *c, v).binary(BinaryOp::Eq, v.clone()));
            }
            filter
        }
        P::IndexProbe {
            table,
            index,
            key,
            filter,
            ..
        } => {
            for (c, part) in index.columns.iter().zip(key) {
                all.push(equals(table, *c, part));
            }
            filter
        }
        P::IndexScan {
            table,
            index,
            lo,
            hi,
            not_null,
            filter,
            ..
        } => {
            let depth = |b: &Option<KeyBound>| b.as_ref().map_or(0, |b| b.values.len());
            let last = depth(lo).max(depth(hi)).saturating_sub(1);
            if let Some(c) = index.columns.get(depth(hi)).filter(|_| *not_null) {
                all.push(X::Column(*c).unary(UnaryOp::IsNotNull));
            }
            for (bound, exact, open) in [
                (lo, BinaryOp::Ge, BinaryOp::Gt),
                (hi, BinaryOp::Le, BinaryOp::Lt),
            ] {
                let Some(b) = bound else { continue };
                for (i, (c, v)) in index.columns.iter().zip(&b.values).enumerate() {
                    let op = match (i == last, b.inclusive) {
                        (false, _) => BinaryOp::Eq,
                        (true, true) => exact,
                        (true, false) => open,
                    };
                    all.push(key_column(table, *c, v).binary(op, v.clone()));
                }
            }
            filter
        }
        _ => &None,
    };
    match filter {
        Some(X::And(v)) => all.extend(v.iter().cloned()),
        Some(e) => all.push(e.clone()),
        None => {}
    }
    match all.len() {
        0 => None,
        1 => all.pop(),
        _ => Some(X::And(all)),
    }
}
