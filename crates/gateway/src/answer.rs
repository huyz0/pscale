//! What a statement answers: its rows on their way to the client, and what follows them.

use std::collections::VecDeque;
use std::sync::Arc;

use pscale_exec::batch::{Batch, Column};
use pscale_exec::memory::{MemoryBudget, Reservation};
use pscale_exec::ops::Run;
use pscale_exec::scalar::Style;
use pscale_sql::cache::Cached;
use pscale_wire::{Field, Format, Output};

use crate::copy::CopyOut;
use crate::cursor::{Cursors, Fetching};
use crate::error::Result;
use crate::pace::Pace;
use crate::rows::{Sender, fields};
use crate::run::Kept;

/// What a statement answers when its rows are sent.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Tag {
    /// `SELECT` and how many rows this `Execute` sent.
    Sent,
    /// A write and how many rows it wrote, or none if it returns them: then those sent count.
    Wrote(&'static str, Option<u64>),
    /// A command, which counts nothing.
    Plain(&'static str),
    /// `COPY TO` and how many rows were sent.
    Copied,
}

/// A statement's rows on their way to the client.
pub(crate) struct Rows {
    pub(crate) run: Option<(Run, Pace)>,
    pub(crate) fetches: bool,
    pub(crate) batch: Batch,
    pub(crate) at: usize,
    /// The batches after that one, if they are read already, and what they take.
    pub(crate) rest: (VecDeque<Batch>, Option<Reservation>),
    /// Whether the statement runs to its end before it stops for its client, as one that writes does.
    pub(crate) whole: bool,
    pub(crate) tag: Tag,
    /// Rows sent by this `Execute`.
    pub(crate) sent: u64,
    pub(crate) style: Style,
    /// What its query takes counts here.
    pub(crate) budget: MemoryBudget,
    pub(crate) columns: Option<Arc<Cached>>,
    /// How a `COPY` writes them.
    pub(crate) copy: Option<Box<CopyOut>>,
    /// They are a cursor's.
    pub(crate) fetching: Option<Box<Fetching>>,
    /// The plan it runs, even when the statement has another by now.
    pub(crate) _held: Option<Arc<Reservation>>,
    /// Keeps what the statement sees once another begins, until its last row is read.
    pub(crate) kept: Option<Arc<Kept>>,
}

impl Rows {
    /// Rows in memory, which `tag` follows.
    pub(crate) fn kept(batch: Batch, tag: Tag) -> Self {
        Rows {
            run: None,
            fetches: batch.rows() > 0,
            batch,
            at: 0,
            rest: Default::default(),
            whole: false,
            tag,
            sent: 0,
            style: Style::default(),
            // Its rows are there already.
            budget: MemoryBudget::new(usize::MAX),
            columns: None,
            copy: None,
            fetching: None,
            _held: None,
            kept: None,
        }
    }

    /// Whether it answers with rows, so that an `Execute` past their end only sends none.
    pub(crate) fn has_rows(&self) -> bool {
        self.fetches && self.copy.is_none()
    }

    /// The names of its columns, for a simple query.
    pub(crate) fn names(&self) -> Vec<String> {
        let columns = self.columns.iter().flat_map(|c| &c.columns);
        columns.map(|c| c.name.clone()).collect()
    }

    /// Makes them those of a `COPY`.
    pub(crate) fn copy(&mut self, copy: CopyOut) {
        self.copy = Some(Box::new(copy));
        self.tag = Tag::Copied;
    }

    /// Whether an `Execute` may ask for some of them.
    pub(crate) fn can_stop(&self) -> bool {
        self.copy.is_none()
    }

    /// Its columns, for a simple query.
    pub(crate) fn fields(&self) -> Vec<Field> {
        self.columns
            .iter()
            .flat_map(|c| fields(&c.columns))
            .collect()
    }

    /// `RowDescription`, for a simple query.
    pub(crate) fn describe(&self, out: &mut Output<'_>) {
        if let Some(c) = &self.columns
            && self.copy.is_none()
            && (!c.columns.is_empty() || matches!(self.tag, Tag::Sent))
        {
            out.fields(&fields(&c.columns));
        }
    }

    /// Whether a simple query gets them in binary.
    pub(crate) fn is_binary(&self) -> bool {
        self.fetching.as_ref().is_some_and(|f| f.binary)
    }

    /// Sends the next rows, at most a batch and at most `max`; false once none are left.
    pub(crate) fn send(
        &mut self,
        max: u64,
        formats: &[Format],
        (sender, cursors): (&mut Sender, &mut Cursors),
        out: &mut Output<'_>,
    ) -> Result<bool> {
        if let Some(f) = &mut self.fetching {
            let sent = cursors.send(f, max, (formats, &self.style), sender, out)?;
            self.sent += sent;
            return Ok(sent > 0);
        }
        while self.at == self.batch.rows() {
            if let Some(next) = self.rest.0.pop_front() {
                (self.batch, self.at) = (next, 0);
                continue;
            }
            let Some((run, pace)) = &mut self.run else {
                (self.batch, self.at, self.rest.1) = (Batch::empty(), 0, None);
                return Ok(false);
            };
            self.at = 0;
            if !pace.step(run, &mut self.batch)? {
                self.run = None;
                self.kept = None;
                self.batch = Batch::empty();
                return Ok(false);
            }
        }
        let left = self.batch.rows() - self.at;
        let n = usize::try_from(max).map_or(left, |max| max.min(left));
        let rows = (self.at, n);
        let copy = self.copy.as_deref();
        sender.send(
            &self.batch,
            rows,
            &self.style,
            (formats, copy),
            &self.budget,
            out,
        )?;
        self.at += n;
        self.sent += n as u64;
        Ok(true)
    }

    /// For a client that asks for some rows and may leave the others: a statement that writes ends before
    /// the first goes out (`FillPortalStore`). So no error of it comes after its writes are committed, and what it reads is
    /// still there if a savepoint made before it is rolled back to.
    pub(crate) fn run_out(&mut self) -> Result<()> {
        let Some((run, pace)) = self.run.as_mut().filter(|_| self.whole) else {
            return Ok(());
        };
        let held = self.rest.1.get_or_insert_with(|| self.budget.reservation());
        let mut batch = Batch::empty();
        while pace.step(run, &mut batch)? {
            if batch.rows() > 0 {
                let kept = batch.compact();
                let columns = kept
                    .columns
                    .iter()
                    .map(|c| size_of::<Column>() + c.heap_bytes());
                held.grow(size_of::<Batch>() + columns.sum::<usize>())?;
                self.rest.0.push_back(kept);
            }
        }
        (self.run, self.kept) = (None, None);
        Ok(())
    }

    /// `CommandComplete`.
    pub(crate) fn complete(&mut self, out: &mut Output<'_>) {
        let sent = std::mem::take(&mut self.sent);
        if let Some(copy) = &self.copy {
            copy.end(out);
        }
        match self.tag {
            Tag::Sent => out.complete("SELECT", Some(sent)),
            Tag::Wrote(tag, n) => out.complete(tag, Some(n.unwrap_or(sent))),
            Tag::Plain(tag) => out.complete(tag, None),
            Tag::Copied => out.complete("COPY", Some(sent)),
        }
    }

    /// `PortalSuspended`.
    pub(crate) fn suspend(&mut self, out: &mut Output<'_>) {
        if let Some((run, _)) = &mut self.run {
            run.rest();
        }
        self.sent = 0;
        out.suspended();
    }
}
