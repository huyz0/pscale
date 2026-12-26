//! A row that another transaction changed before this one had its lock.

use pscale_exec::batch::Batch;
use pscale_exec::row::encode;
use pscale_exec::types::Datum;
use std::pin::pin;

use super::{Source, Target};
use crate::error::Result;
use crate::pace::Pace;
use crate::written::Written;

impl Target<'_> {
    /// `EvalPlanQual`: the row as it is now under `key`, if it still passes the statement's
    /// conditions, with the values computed from it, from what it was joined to, `beside`, and
    /// from what `source` computed once.
    pub(super) async fn recheck(
        &self,
        key: &[u8],
        beside: &[Datum],
        source: &mut Source<'_>,
    ) -> Result<Option<Vec<Datum>>> {
        let now = self.at(key).read_latest(key, |r| r.map(<[u8]>::to_vec));
        let now = self.st.stop.unless(pin!(now)).await?;
        let Some(now) = now else {
            return Ok(None);
        };
        let now = self.table_of(key).rows.whole(now)?;
        Ok(self.again((Some(now), beside), source, 1).await?.pop())
    }

    /// The rows of a `MERGE` for the row that is now under `key`, if it is not gone, and what it was
    /// joined to, `beside`, if it was: with neither fit for the other any more there may be two.
    pub(super) async fn recheck_all(
        &self,
        key: Option<&[u8]>,
        beside: &[Datum],
        source: &mut Source<'_>,
    ) -> Result<Vec<Vec<Datum>>> {
        let mut now = None;
        if let Some(key) = key {
            let read = self.at(key).read_latest(key, |r| r.map(<[u8]>::to_vec));
            let read = self.st.stop.unless(pin!(read)).await?;
            now = read.map(|r| self.table_of(key).rows.whole(r)).transpose()?;
        }
        self.again((now, beside), source, 2).await
    }

    /// Up to `most` rows of the source over the row `now` and `beside`.
    async fn again(
        &self,
        (now, beside): (Option<Vec<u8>>, &[Datum]),
        source: &mut Source<'_>,
        most: usize,
    ) -> Result<Vec<Vec<Datum>>> {
        let Some(query) = &self.write.recheck else {
            return Ok(Vec::new());
        };
        let mut changed = Written::new(self.st);
        // One row even without columns: the join has to find it.
        let mut value = Vec::new();
        encode(beside, &self.write.beside, &mut value)?;
        changed.push(value)?;
        if !self.is_joined(beside) {
            changed.alone();
        }
        if let Some(now) = now {
            changed.push(now)?;
        }
        let mut run = self.st.run(query, changed)?;
        let mut batch = Batch::empty();
        let mut pace = Pace::new(query, &self.st.node);
        let (_, source) = source.batch();
        run.swap_values(source);
        let mut found = Vec::new();
        while found.len() < most && pace.step(&mut run, &mut batch)? {
            let left = most - found.len();
            found.extend((0..batch.rows().min(left)).map(|i| batch.row(i)));
        }
        run.swap_values(source);
        Ok(found)
    }
}
