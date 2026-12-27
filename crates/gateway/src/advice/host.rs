//! What a query's scans tell of themselves, and `pscale.index_suggestions`.

use std::sync::Arc;
use std::time::Duration;

use pscale_catalog::Snapshot;
use pscale_exec::func::quote_ident;
use pscale_exec::plan::TableRef;
use pscale_exec::scalar::session::{Passing, Scanned, Served};
use pscale_exec::sets::Row;
use pscale_exec::types::{Datum, TypeKind};
use pscale_exec::{ExecError, Result};
use pscale_sql::foreign::ForeignKey;
use pscale_sql::plan::advise;
use pscale_sql::{Catalog, ColumnDef};

use super::listed::{Suggestion, Table};
use crate::host::Caller;
use crate::source::sizes::Sized;

/// About what a value takes in an entry, with what ends it: of a type whose values are all as long, and
/// of any other.
const SHORT: u64 = 9;
const LONG: u64 = 17;

fn width(ty: u32) -> u64 {
    let Some(kind) = TypeKind::of_oid(ty) else {
        return LONG;
    };
    match kind {
        TypeKind::Bool | TypeKind::Int2 | TypeKind::Int4 | TypeKind::Int8 | TypeKind::Oid => SHORT,
        TypeKind::Float4 | TypeKind::Float8 | TypeKind::Date | TypeKind::Time => SHORT,
        TypeKind::Timestamp | TypeKind::TimestampTz | TypeKind::Money => SHORT,
        _ => LONG,
    }
}

fn row(s: &Suggestion, catalog: &Snapshot) -> Option<Row> {
    let def = catalog.table_by_id(s.table)?;
    let column = |c: &usize| def.columns.get(*c);
    let names = s.columns.iter().filter_map(column);
    let names: Vec<_> = names.map(|c| quote_ident(&c.name)).collect();
    let definition = format!(
        "CREATE INDEX ON {}.{} ({})",
        quote_ident(&def.schema),
        quote_ident(&def.name),
        names.join(", ")
    );
    // An entry has the row's key too.
    let key = def.primary_key.iter().flatten();
    let key = key.filter(|c| !s.columns.contains(c));
    let entry: u64 = { s.columns.iter().chain(key) }
        .filter_map(column)
        .map(|c| width(c.ty.oid))
        .sum();
    let number = |n: u64| Datum::Int8(i64::try_from(n).unwrap_or(i64::MAX));
    let saved = Duration::from_nanos(s.saved).as_secs_f64() * 1e3;
    Some(vec![
        Datum::Text(def.schema.as_str().into()),
        Datum::Text(def.name.as_str().into()),
        Datum::Text(definition.into()),
        number(s.scans),
        number(s.read),
        number(s.found),
        number(s.entries),
        Datum::Float8(saved),
        number(s.rows.saturating_mul(entry)),
    ])
}

impl Caller {
    /// What an index could do for a scan that has passed many rows, if the session wants to know.
    pub(crate) fn passed(&self, scan: &Passing<'_>) -> Option<Served> {
        let wanted = self.lent.with(|gucs, _| Ok(gucs.get().advised)).ok()?;
        let own = !pscale_syscat::is_system(scan.table.id);
        (wanted && own).then(|| advise(scan)).flatten()
    }

    pub(crate) fn passed_more(&self, table: &TableRef, served: &Served, told: [&Scanned; 2]) {
        if let (Some(open), Ok(id)) = (self.open.upgrade(), u32::try_from(table.id)) {
            open.advice.scanned(id, served, told);
        }
    }

    /// The rows of `pscale.unused_indexes`: those that a person could do without.
    pub(crate) fn unread(&self) -> Result<Vec<Row>> {
        let (open, catalog) = (self.data()?, self.seen()?);
        let mut out = Vec::new();
        for id in catalog.plain_indexes() {
            let Some(days) = open.advice.uses.unread(id) else {
                continue;
            };
            let Some(t) = catalog.table_of(id) else {
                continue;
            };
            let Some(i) = t.def.indexes.iter().find(|i| i.id == id) else {
                continue;
            };
            // Its checks look for the rows that refer to one by it.
            let checks = |k: &Arc<ForeignKey>| {
                let first = i.columns.get(..k.columns.len());
                first.is_some_and(|first| first.iter().all(|c| k.columns.contains(c)))
            };
            if t.foreign.iter().any(checks) {
                continue;
            }
            let (schema, name) = (quote_ident(&t.def.schema), quote_ident(&i.name));
            out.push(vec![
                Datum::Text(t.def.schema.as_str().into()),
                Datum::Text(t.def.name.as_str().into()),
                Datum::Text(i.name.as_str().into()),
                Datum::Int4(days as i32),
                Datum::Text(format!("DROP INDEX {schema}.{name}").into()),
            ]);
        }
        Ok(out)
    }

    /// The rows of `pscale.index_suggestions`.
    pub(crate) fn suggested(&self) -> Result<Vec<Row>> {
        let gone = || ExecError::unsupported("index suggestions outside a statement");
        let (open, catalog) = (self.data()?, self.seen()?);
        let txn = self.lent.txn().ok_or_else(gone)?;
        let sized = Sized {
            catalog: &catalog,
            sizes: &open.sizes,
            history: &open.history,
            txn: &txn,
            stop: &self.stop,
            db: open.data.id(),
            home: open.data.home(),
            spread: open.data.is_spread(),
        };
        let table = |id: u32| {
            let t = catalog.by_id(id)?;
            let mut indexes: Vec<_> = { t.indexes.iter() }
                .map(|i| (i.columns.clone(), !i.unique))
                .collect();
            indexes.extend(t.def.primary_key.clone().map(|k| (k, true)));
            // A column that was dropped keeps its place.
            let gone = |c: &ColumnDef| c.is_hidden();
            Some(Table {
                gone: { t.def.columns.iter().map(gone) }.collect(),
                rows: sized.rows(&t.def)? as u64,
                indexes,
                key: t.def.primary_key.clone().unwrap_or_default(),
            })
        };
        let listed = open.advice.listed(table);
        self.stop.interrupt.check()?;
        Ok(listed.iter().filter_map(|s| row(s, &catalog)).collect())
    }
}
