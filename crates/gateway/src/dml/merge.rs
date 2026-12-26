//! `MERGE`: each row of the source says what is done with it (`ExecMerge`).

use pscale_exec::batch::Batch;
use pscale_exec::plan::{Action, Merge};
use pscale_exec::types::Datum;
use pscale_sql::plan::program::WriteKind;
use pscale_sql::{SqlError, SqlState};
use pscale_txn::{Current, LockMode};

use super::alone::Alone;
use super::list::{List, Source};
use super::{Target, split};
use crate::error::Result;

/// The error of a second change of one row (`ExecMergeMatched`).
pub(super) fn twice() -> SqlError {
    let e = "MERGE command cannot affect row a second time";
    SqlError::new(SqlState::CARDINALITY_VIOLATION, e)
        .with_hint("Ensure that not more than one source row matches any one target row.")
}

impl Target<'_> {
    pub(super) fn merge(&self) -> Option<(&[usize], &Merge)> {
        match &self.write.kind {
            WriteKind::Merge(columns, m) => Some((columns, m)),
            _ => None,
        }
    }

    /// Whether nothing is done with the row `at` of `batch`.
    pub(super) fn leaves(&self, batch: &Batch, at: usize) -> bool {
        self.merge().is_some() && {
            let last = self.root.rows.columns.len() + self.write.beside.len() - 1;
            let at = batch.sel.as_ref().map_or(at, |s| s[at] as usize);
            batch.columns[last].datum(at).is_null()
        }
    }

    /// What is done with a row that has `beside` it.
    pub(super) fn action(&self, beside: &[Datum]) -> Option<Action> {
        match (self.merge(), beside.last()) {
            (Some((_, m)), Some(Datum::Int4(at))) => m.actions.get(*at as usize).copied(),
            _ => None,
        }
    }

    /// Whether what `beside` says stands for no row that the target's was joined to.
    pub(super) fn is_joined(&self, beside: &[Datum]) -> bool {
        let mark = self.merge().and_then(|(_, m)| m.from);
        mark.is_none_or(|at| !beside[at].is_null())
    }

    /// Does what is left to do with a row whose lock ended in `found`: one that changed is joined
    /// again to the row that it was joined to, and both may be left without the other.
    pub(super) async fn merge_again(
        &mut self,
        found: Current,
        mode: LockMode,
        beside: &[Datum],
        source: &mut Source<'_>,
    ) -> Result<Alone> {
        let now = match found {
            Current::Same => return Ok(Alone::Done),
            Current::SelfModified | Current::Held => return Err(twice().into()),
            Current::Changed(now) => Some(now),
            Current::Deleted => None,
        };
        let mut rows = self.recheck_all(now.as_deref(), beside, source).await?;
        let width = self.root.rows.columns.len();
        let last = width + self.write.beside.len();
        // The target's row first.
        let inserts = |row: &Vec<Datum>| self.action(&row[width..last]) == Some(Action::Insert);
        rows.sort_by_key(inserts);
        let (mut wrote, mut took) = (0, false);
        for row in rows {
            match (self.action(&row[width..last]), &now) {
                (None, _) => continue,
                (Some(Action::Insert), _) => self.insert_merged(row).await?,
                (Some(Action::Update | Action::Delete), Some(now)) => {
                    let kind = &self.write.kind;
                    self.changed(now, mode, row, kind).await?;
                    took = true;
                }
                (Some(_), None) => {
                    return Err(SqlError::internal("a MERGE that changes no row").into());
                }
            }
            wrote += 1;
        }
        Ok(Alone::Row { wrote, took })
    }

    /// Inserts what `row`, one of the source's, says.
    async fn insert_merged(&mut self, mut row: Vec<Datum>) -> Result<()> {
        if self.is_divided() {
            self.find_place(&row).await?;
        }
        let place = std::mem::take(&mut self.place);
        if let Some(e) = place.refused {
            return Err(e);
        }
        self.on = place.to;
        let broken = self.broken(&mut row);
        let beside = self.beside(&mut row);
        let columns = self.merge().map_or(&[][..], |(columns, _)| columns);
        let (_, new) = split(row, self.root.rows.columns.len(), columns);
        if self.root.has_row_id() {
            return self.with_next_id(new, beside, &broken).await;
        }
        let mut list = List::default();
        let added = self
            .insert(&mut list, &new, &broken)
            .and_then(|()| self.refer(&mut list, &new, None))
            .and_then(|()| self.check_views(&new, &broken));
        self.run_one(&list, 0, &new).await?;
        added?;
        self.look_referred(&mut list).await?;
        let kept = self.kept(&list, new, beside)?;
        self.keep(kept)
    }
}
