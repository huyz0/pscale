//! What a statement writes before its rows go out: its own write, and those in its `WITH`, all of
//! which see the tables as they were before it.

use std::collections::VecDeque;

use pscale_catalog::{Snapshot, Table};
use pscale_exec::batch::Batch;
use pscale_exec::ops::Run;
use pscale_sql::SqlError;
use pscale_sql::plan::Program;
use pscale_sql::plan::program::{Part, Write};

use crate::dml::{self, List, Wrote};
use crate::error::Result;
use crate::foreign::After;
use crate::pace::Pace;
use crate::run::Statement;
use crate::written::Written;

/// What a statement wrote.
#[derive(Default)]
pub(crate) struct Ran {
    /// How many rows, those of its `WITH` aside.
    pub(crate) count: u64,
    /// How many each of its `WITH` wrote, in the order that they ran.
    pub(crate) beside: Vec<u64>,
    /// Those rows, for `RETURNING`.
    pub(crate) rows: Option<Written>,
    /// Has the init values computed so far.
    pub(crate) values: Option<Run>,
    /// What is to be done for foreign keys once all is written.
    pub(crate) after: VecDeque<After>,
}

/// Runs the writes of `program`, with the room of `list`.
pub(crate) async fn writes(
    st: &Statement,
    program: &Program,
    catalog: &Snapshot,
    list: &mut List,
) -> Result<Ran> {
    let mut ran = Ran::default();
    let (main, with) = match program {
        Program::With(w) => (&w.main, Some(w)),
        main => (main, None),
    };
    for part in with.iter().flat_map(|w| &w.before) {
        beside(st, part, catalog, list, &mut ran).await?;
    }
    if let Program::Write(w) = main {
        let wrote = write(st, w, catalog, list, ran.values.as_mut()).await?;
        ran.after.extend(wrote.after);
        (ran.count, ran.rows, ran.values) = (wrote.count, wrote.rows, Some(wrote.source));
    }
    for part in with.iter().flat_map(|w| &w.after) {
        beside(st, part, catalog, list, &mut ran).await?;
    }
    Ok(ran)
}

/// Runs a write of the `WITH`, and gives the rows that it returns to those after it.
async fn beside(
    st: &Statement,
    Part { init, write: w, .. }: &Part,
    catalog: &Snapshot,
    list: &mut List,
    ran: &mut Ran,
) -> Result<()> {
    let mut wrote = write(st, w, catalog, list, ran.values.as_mut()).await?;
    ran.after.extend(wrote.after);
    ran.beside.push(wrote.count);
    let mut run = match (&w.returning, wrote.rows) {
        (Some(q), Some(rows)) => {
            let mut run = st.run(q, rows)?;
            run.swap_values(&mut wrote.source);
            run.all();
            let mut pace = Pace::new(q, &st.node);
            let mut batch = Batch::empty();
            while pace.step(&mut run, &mut batch)? {
                run.give_rows(*init, &batch)?;
            }
            run
        }
        _ => wrote.source,
    };
    run.give_rows(*init, &Batch::empty())?;
    ran.values = Some(run);
    Ok(())
}

async fn write(
    st: &Statement,
    w: &Write,
    catalog: &Snapshot,
    list: &mut List,
    values: Option<&mut Run>,
) -> Result<Wrote> {
    dml::write(st, w, table_of(catalog, w.table.id)?, list, values).await
}

/// The table `id` of a write.
pub(crate) fn table_of(catalog: &Snapshot, id: u64) -> Result<&Table> {
    let table = u32::try_from(id).ok().and_then(|id| catalog.by_id(id));
    let e = "a write to a table not in the catalog";
    Ok(table.ok_or_else(|| SqlError::internal(e))?)
}
