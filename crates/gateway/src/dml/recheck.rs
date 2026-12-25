//! A row that another transaction changed before this one had its lock.

use pscale_exec::batch::Batch;
use pscale_exec::types::Datum;
use std::pin::pin;

use super::{Source, Target};
use crate::error::Result;
use crate::pace::Pace;
use crate::written::Written;

impl Target<'_> {
    /// `EvalPlanQual`: the row as it is now under `key`, if it still passes the statement's
    /// conditions, with the values computed from it and from what `source` computed once.
    pub(super) async fn recheck(
        &self,
        key: &[u8],
        source: &mut Source<'_>,
    ) -> Result<Option<Vec<Datum>>> {
        let now = self.at.read_latest(key, |r| r.map(<[u8]>::to_vec));
        let now = self.st.stop.unless(pin!(now)).await?;
        let (Some(now), Some(query)) = (now, &self.write.recheck) else {
            return Ok(None);
        };
        let mut changed = Written::new(self.st);
        changed.push(now)?;
        let mut run = self.st.run(query, changed)?;
        let mut batch = Batch::empty();
        let mut pace = Pace::new(query, &self.st.node);
        let Source::Batch(_, source) = source else {
            unreachable!("a row of COPY that was there before");
        };
        run.swap_values(source);
        let mut found = None;
        while found.is_none() && pace.step(&mut run, &mut batch)? {
            // The first, if a join gives several: which one is not defined.
            found = (batch.rows() > 0).then(|| batch.row(0));
        }
        run.swap_values(source);
        Ok(found)
    }
}
