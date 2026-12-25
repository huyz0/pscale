//! The key of a search index: a column, or `to_tsvector` of one.

use pg_query::protobuf::Node;
use pscale_exec::scalar::eval::Env;
use pscale_exec::scalar::search::Configuration;
use pscale_exec::types::{Datum, TypeKind};

use crate::bind::bind_key;
use crate::bind::target::figure_colname;
use crate::catalog::TableDef;
use crate::error::SqlResult;
use crate::ir::{CastKind, ColId, Expr, Value};
use crate::pgcat::pg;
use crate::plan::generic::for_each_rel_expr;
use crate::plan::literals;
use crate::types::{BPCHAR, Oid, SqlType, TEXT, VARCHAR};

/// An index's key that is an expression, as written.
#[derive(Clone, Debug, PartialEq)]
pub struct KeyExpr {
    pub(crate) sql: String,
    pub(crate) node: Node,
}

/// What an index is asked to have of each row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key {
    /// Its type.
    pub ty: SqlType,
    /// The column it is or is made of, by ordinal; none if it is an expression that no index is over.
    pub column: Option<usize>,
    /// The configuration by which `to_tsvector` makes it of the column; none for the column itself.
    pub config: Option<Oid>,
    /// Whether it may be another value for the same row later.
    pub mutable: bool,
}

impl Key {
    /// The column number `column` of a table, which is of type `ty`.
    pub fn of_column(column: usize, ty: SqlType) -> Key {
        Key {
            ty,
            column: Some(column),
            config: None,
            mutable: false,
        }
    }
}

/// `to_tsvector` of a configuration and `text`, `jsonb` or `json`.
pub(crate) const TO_TSVECTOR: [Oid; 3] = [3745, 4211, 4212];

impl KeyExpr {
    /// What Postgres calls it (`FigureIndexColname`).
    pub fn name(&self) -> &str {
        match figure_colname(&self.node) {
            (_, 0) => "expr",
            (name, _) => name,
        }
    }

    /// What it is over the rows of `table`, its literals read under `env`.
    pub fn read(&self, table: &TableDef, env: &Env<'_>) -> SqlResult<Key> {
        let mut e = bind_key(&self.sql, &self.node, table)?;
        let mut key = Key {
            ty: e.ty(),
            column: None,
            config: None,
            mutable: is_mutable(&e),
        };
        let slots = literals(&mut e);
        // Each is read, as Postgres does; only the first can be a configuration.
        let read = |s: &crate::plan::Slot| s.read(&s.value, env, &self.sql, s.loc);
        let values: Vec<Datum> = slots.iter().map(read).collect::<SqlResult<_>>()?;
        match &e {
            Expr::Col { id, .. } => key.column = Some(*id as usize),
            Expr::Func { oid, args, .. } if TO_TSVECTOR.contains(oid) => {
                if let (
                    [Expr::Param { n: 1, .. }, text],
                    [Datum::Word(TypeKind::Regconfig, config)],
                ) = (&args[..], &values[..])
                    && let Some(column) = column(text)
                    && let Ok(config) = Oid::try_from(*config)
                {
                    key.column = Some(column as usize);
                    key.config = Some(config);
                }
            }
            _ => {}
        }
        Ok(key)
    }
}

/// The column that `e` is, maybe as a `text`: its number.
pub(crate) fn column(e: &Expr) -> Option<ColId> {
    match e {
        Expr::Col { id, .. } => Some(*id),
        // Of a `char(n)` only blanks at the end go, which make no word.
        Expr::Cast {
            arg,
            ty,
            kind: CastKind::Relabel | CastKind::Func(_),
            ..
        } if ty.oid == TEXT && matches!(arg.ty().oid, VARCHAR | BPCHAR) => column(arg),
        _ => None,
    }
}

/// The configuration that `name` is a plain name of, whatever the search path: all there are lie in
/// `pg_catalog`, which is always on it.
pub(crate) fn configuration(name: &str) -> Option<Configuration> {
    let name = name.strip_prefix("pg_catalog.").unwrap_or(name);
    Configuration::all().find(|c| c.name().eq_ignore_ascii_case(name))
}

/// Has each literal in `e` that names the configuration of a `to_tsvector` be the plan's own, and no
/// parameter: which index has the same words depends on it.
pub(crate) fn keep_configurations(e: &mut Expr) {
    if let Expr::Func { oid, args, .. } = e
        && TO_TSVECTOR.contains(oid)
        && let Some(Expr::Cast { arg, .. }) = args.first_mut()
        && let Expr::Const { value, slot, .. } = &mut **arg
        && matches!(value, Value::Str(s) if configuration(s).is_some())
    {
        *slot = None;
    }
    for c in e.children_mut() {
        keep_configurations(c);
    }
    if let Expr::Subquery { rel, .. } = e {
        for_each_rel_expr(rel, &mut keep_configurations);
    }
}

/// `contain_mutable_functions`.
fn is_mutable(e: &Expr) -> bool {
    let mut mutable = false;
    let changes = |v: u8| v != b'i';
    let proc = |oid: Oid| {
        let p = pg().procs.iter().find(|p| p.oid == oid);
        p.is_some_and(|p| changes(p.volatility))
    };
    e.visit(&mut |e| {
        mutable |= match e {
            Expr::Func { oid, .. } => proc(*oid),
            Expr::Cast {
                kind: CastKind::Func(oid),
                ..
            } => proc(*oid),
            Expr::Op { oid, .. } => {
                let at = pg().op_by_oid.get(oid);
                at.is_some_and(|at| changes(pg().operators[*at].volatility))
            }
            _ => false,
        }
    });
    mutable
}
