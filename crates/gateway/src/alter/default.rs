//! What the default of a new column gives the rows that are there.

use std::sync::Arc;

use pscale_catalog::{Error, Fill};
use pscale_exec::batch::Batch;
use pscale_exec::expr::Expr;
use pscale_exec::memory::MemoryBudget;
use pscale_exec::ops::{KeyEnd, RowCursor, Run, Settings, TableSource};
use pscale_exec::plan::{IndexRef, PhysicalPlan, TableRef};
use pscale_exec::row::encode;
use pscale_exec::types::Datum;
use pscale_sql::cache::PlanCache;
use pscale_sql::plan::Program;
use pscale_sql::plan::program::Write;
use pscale_sql::types::{INT8, SqlType, VECTOR};
use pscale_sql::{Catalog, ColumnDef, MemCatalog, Place, SqlError, TableDef};

use crate::guc::follow;
use crate::session::Session;

/// The table without rows that a default reads.
struct Nothing;

type Cursor = Box<dyn RowCursor + Send>;

fn no_table<T>() -> pscale_exec::Result<T> {
    Err(pscale_exec::ExecError::unsupported("a table in a default"))
}

impl TableSource for Nothing {
    fn scan(&self, _: &TableRef) -> pscale_exec::Result<Cursor> {
        no_table()
    }

    fn get(&self, _: &TableRef, _: &[Datum], _: &mut Vec<u8>) -> pscale_exec::Result<bool> {
        no_table()
    }

    fn range(
        &self,
        _: &TableRef,
        _: &IndexRef,
        _: Option<KeyEnd<'_>>,
        _: Option<KeyEnd<'_>>,
    ) -> pscale_exec::Result<Cursor> {
        no_table()
    }
}

/// Whether what `plan` gives is computed by a volatile function.
fn is_volatile(plan: &PhysicalPlan) -> bool {
    match plan {
        PhysicalPlan::Values { rows, .. } => rows.iter().flatten().any(Expr::is_volatile),
        PhysicalPlan::Project { input, exprs, .. } => {
            exprs.iter().any(|(e, _)| e.is_volatile()) || is_volatile(input)
        }
        _ => true,
    }
}

impl Session {
    /// What new column `c`, which has a default, holds in the rows that are there: like Postgres one
    /// value for all, computed now, unless its default is volatile.
    pub(super) fn fill_of(&self, c: &ColumnDef) -> Result<Fill, Error> {
        // A search index reads rows as they are stored.
        if c.ty.oid == VECTOR {
            return Ok(Fill::Each);
        }
        let write = self.insert_of(c)?;
        if is_volatile(&write.source.root) {
            return Ok(Fill::Each);
        }
        let settings = Settings {
            params: Arc::new([]),
            style: self.gucs.get().style.clone(),
            now: Some(self.block.now()),
            session: Some(Arc::clone(&self.calls)),
            budget: MemoryBudget::new(self.node.settings.query_memory),
            interrupt: Some(Arc::clone(&self.stop.interrupt)),
            helpers: None,
            watch: None,
            learns: None,
        };
        let mut run = Run::new(Arc::clone(&write.source), settings, Arc::new(Nothing))?;
        let mut batch = Batch::empty();
        while run.next(&mut batch)? {
            if batch.rows() > 0 {
                let mut out = Vec::new();
                encode(&batch.row(0)[..1], &write.table.columns[..1], &mut out)?;
                return Ok(Fill::Same(out.into()));
            }
        }
        Err(SqlError::internal("a default without a value").into())
    }

    /// The `INSERT` of its default into a table of column `c` alone.
    fn insert_of(&self, c: &ColumnDef) -> Result<Arc<Write>, Error> {
        let row_id = ColumnDef {
            name: "".into(),
            ty: SqlType::new(INT8),
            not_null: true,
            old_nulls: false,
            default: None,
            identity: None,
            stats: None,
        };
        let mut c = c.clone();
        c.not_null = false;
        let mut catalog = MemCatalog::new();
        catalog.put(TableDef {
            id: 1,
            schema: "public".into(),
            name: "t".into(),
            columns: vec![c, row_id],
            primary_key: Some(vec![1]),
            indexes: Vec::new(),
            searches: Vec::new(),
            checks: Vec::new(),
            rows: None,
            short: None,
            heap: 0,
            made: None,
            divided: None,
            place: Place::Home,
        });
        let d = self.gucs.get();
        let mut key = self.key.clone();
        key.catalog_version = catalog.version();
        follow(&mut key, d);
        let sql = "INSERT INTO public.t DEFAULT VALUES";
        let planned = PlanCache::new(0).plan(&catalog, &d.bind, &key, sql, &self.env())?;
        match &planned.plan.generic.program {
            Program::Write(w) => Ok(Arc::clone(w)),
            _ => Err(SqlError::internal("an INSERT that does not write").into()),
        }
    }
}
