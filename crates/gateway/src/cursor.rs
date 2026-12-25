//! Cursors: a query whose rows are asked for by `FETCH` (`portalcmds.c`, `DoPortalRunFetch`).

mod taken;

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Mutex, PoisonError};

use pscale_exec::batch::Batch;
use pscale_exec::memory::{MemoryBudget, Reservation};
use pscale_exec::scalar::Style;
use pscale_sql::utility::{Declare, Fetch, Towards};
use pscale_wire::{Field, Format, Output, PgError};

use crate::answer::{Rows, Tag};
use crate::block::Mark;
use crate::error::{Failure, Result, fail};
use crate::named::columns_of;
use crate::rows::Sender;
use crate::run::Text;
use crate::session::{Session, grow};
use taken::Taken;

/// To the end.
const ALL: u64 = u64::MAX;

/// A `FETCH` whose rows are being sent.
pub(crate) struct Fetching {
    name: Box<str>,
    left: u64,
    back: bool,
    /// The cursor's rows go to a simple query in binary.
    pub(crate) binary: bool,
    /// Its rows, taken from the cursor all at once.
    taken: Option<Taken>,
}

/// What the rows of a cursor may take that was declared neither `SCROLL` nor `NO SCROLL`. Postgres
/// lets it go back if its plan can; here it can until it has read more than this.
const UNASKED: usize = 1 << 20;

/// Which rows a cursor keeps once they are fetched.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Keeps {
    None,
    /// All, as long as they take no more than [`UNASKED`].
    Few,
    All,
}

/// Rows of one of a cursor's batches: which one, the first of them, how many.
type Run = (usize, usize, usize);

/// A cursor.
struct Cursor {
    /// What is still to be read. The lock is never taken: a session is shared, one of these is not.
    query: Mutex<Option<Rows>>,
    fields: Vec<Field>,
    /// When it was made, unless its transaction is over.
    mark: Option<Mark>,
    /// Whether it can go back: all rows read are here.
    scroll: bool,
    hold: bool,
    binary: bool,
    /// A `FETCH` failed: none follows.
    failed: bool,
    keeps: Keeps,
    /// Rows read, each batch with how many came before it.
    batches: VecDeque<(u64, Batch)>,
    /// How many rows were read.
    read: u64,
    /// The row it is on, from 1; 0 is before the first and `read + 1`, once all are read, behind the
    /// last.
    at: u64,
    /// Rows on their way backwards.
    turned: Batch,
    /// What the rows it keeps take of what the session may keep of them.
    kept: Reservation,
    /// What their texts may take.
    budget: MemoryBudget,
    _held: Reservation,
}

impl Cursor {
    /// Reads the next batch; false at the end.
    fn read(&mut self) -> Result<bool> {
        let query = self.query.get_mut().unwrap_or_else(PoisonError::into_inner);
        let Some((run, pace)) = query.as_mut().and_then(|q| q.run.as_mut()) else {
            return Ok(false);
        };
        let mut batch = match self.keeps {
            Keeps::Few | Keeps::All => Batch::empty(),
            // Its rows are all fetched.
            Keeps::None => self.batches.pop_front().map_or_else(Batch::empty, |b| b.1),
        };
        loop {
            if !pace.step(run, &mut batch)? {
                *query = None;
                return Ok(false);
            }
            if batch.rows() > 0 {
                break;
            }
        }
        if self.keeps != Keeps::None {
            if batch.sel.is_some() {
                batch = batch.compact();
            }
            let bytes: usize = batch.columns.iter().map(|c| c.heap_bytes()).sum();
            let grown = grow(&mut self.kept, bytes + size_of::<Batch>());
            if self.keeps == Keeps::All {
                grown?;
            } else if grown.is_err() || self.kept.bytes() > UNASKED {
                (self.keeps, self.scroll) = (Keeps::None, false);
                self.batches.clear();
                self.kept = self.kept.another();
            }
        }
        let before = self.read;
        self.read += batch.rows() as u64;
        self.batches.push_back((before, batch));
        Ok(true)
    }

    /// Reads all that is left, which its transaction may not outlive.
    fn keep(&mut self) -> Result<()> {
        let kept = std::mem::replace(&mut self.keeps, Keeps::All);
        if let (Keeps::None, Some((_, first))) = (kept, self.batches.front()) {
            let bytes: usize = first.columns.iter().map(|c| c.heap_bytes()).sum();
            grow(&mut self.kept, bytes)?;
        }
        while self.read()? {}
        Ok(())
    }

    /// The batch with row `n`, counted from 0, and its place there.
    fn find(&self, n: u64) -> (usize, usize) {
        let i = self.batches.partition_point(|(before, _)| *before <= n) - 1;
        (i, (n - self.batches[i].0) as usize)
    }

    /// Goes on to the next rows, at most `n` of them; `None` behind the last.
    fn forward(&mut self, n: u64) -> Result<Option<Run>> {
        while self.at >= self.read {
            if !self.read()? {
                self.at = self.read + 1;
                return Ok(None);
            }
        }
        let (i, from) = self.find(self.at);
        let left = self.batches[i].1.rows() - from;
        let n = usize::try_from(n).map_or(left, |n| n.min(left));
        self.at += n as u64;
        Ok(Some((i, from, n)))
    }

    /// Goes back to the rows before, at most `n` of them; `None` before the first.
    fn back(&mut self, n: u64) -> Option<Run> {
        if self.at <= 1 {
            self.at = 0;
            return None;
        }
        let (i, last) = self.find(self.at - 2);
        let n = usize::try_from(n).map_or(last + 1, |n| n.min(last + 1));
        self.at -= n as u64;
        Some((i, last + 1 - n, n))
    }

    fn check_scroll(&self) -> Result<()> {
        if self.scroll {
            return Ok(());
        }
        let e: Failure = PgError::error(*b"55000", "cursor can only scan forward").into();
        Err(e.with_hint("Declare it with SCROLL option to enable backward scan."))
    }

    fn rewind(&mut self) -> Result<()> {
        if self.at > 0 {
            self.check_scroll()?;
            self.at = 0;
        }
        Ok(())
    }

    /// `PortalRunSelect`, but nobody gets the rows: how many it passed.
    fn pass(&mut self, n: u64, back: bool) -> Result<u64> {
        if back {
            self.check_scroll()?;
        }
        let mut left = n;
        while left > 0 {
            let run = if back {
                self.back(left)
            } else {
                self.forward(left)?
            };
            let Some((_, _, got)) = run else { break };
            left -= got as u64;
        }
        Ok(n - left)
    }

    /// `DoPortalRunFetch`: goes to where the rows of `f` begin. How many follow, and whether
    /// backwards; or how many a `MOVE` passed.
    fn go(&mut self, f: &Fetch) -> Result<(u64, bool)> {
        let n = f.count.unsigned_abs();
        let n = if n >= Fetch::ALL as u64 { ALL } else { n };
        let ahead = f.count > 0;
        match f.towards {
            Towards::Absolute => {
                if f.count < 0 {
                    self.pass(ALL, false)?;
                    if n > 1 {
                        self.pass(n - 1, true)?;
                    }
                    return self.end(1, true, f.moves);
                }
                if n <= self.at {
                    self.rewind()?;
                }
                if ahead {
                    self.pass(n - 1 - self.at, false)?;
                }
                self.end(u64::from(ahead), false, f.moves)
            }
            Towards::Relative if n > 0 => {
                if n > 1 {
                    self.pass(n - 1, !ahead)?;
                }
                self.end(1, !ahead, f.moves)
            }
            towards if n == 0 => {
                let on_row = self.at > 0 && self.at <= self.read;
                if f.moves {
                    return Ok((u64::from(on_row), false));
                }
                if on_row {
                    self.pass(1, true)?;
                } else if towards == Towards::Backward {
                    self.check_scroll()?;
                }
                Ok((u64::from(on_row), false))
            }
            towards => {
                let back = (towards == Towards::Backward) == ahead;
                if back && f.moves && n == ALL && self.at == 0 {
                    return Ok((0, true));
                }
                self.end(n, back, f.moves)
            }
        }
    }

    fn end(&mut self, n: u64, back: bool, moves: bool) -> Result<(u64, bool)> {
        if back {
            self.check_scroll()?;
        }
        let n = if moves { self.pass(n, back)? } else { n };
        Ok((n, back))
    }

    /// Sends some more rows of `f`: how many, or none at its end.
    fn send(
        &mut self,
        f: &mut Fetching,
        max: u64,
        (formats, style): (&[Format], &Style),
        sender: &mut Sender,
        out: &mut Output<'_>,
    ) -> Result<u64> {
        let n = f.left.min(max);
        let run = match f.back {
            _ if n == 0 => None,
            true => self.back(n),
            false => self.forward(n)?,
        };
        let Some((i, from, n)) = run else {
            f.left = 0;
            return Ok(0);
        };
        let batch = &self.batches[i].1;
        let (batch, from) = if f.back {
            let rows: Vec<u32> = (from as u32..(from + n) as u32).rev().collect();
            let columns = batch.columns.iter().map(|c| c.gather(&rows)).collect();
            self.turned = Batch::new(columns, n);
            (&self.turned, 0)
        } else {
            (batch, from)
        };
        sender.send(batch, (from, n), style, (formats, None), &self.budget, out)?;
        f.left -= if f.left == ALL { 0 } else { n as u64 };
        Ok(n as u64)
    }
}

/// A session's cursors.
#[derive(Default)]
pub(crate) struct Cursors(BTreeMap<Box<str>, Box<Cursor>>);

impl Cursors {
    /// The columns of `name`, if there is such a cursor.
    pub(crate) fn fields(&self, name: &str) -> Option<&[Field]> {
        self.0.get(name).map(|c| &*c.fields)
    }

    pub(crate) fn close(&mut self, name: &str) -> bool {
        self.0.remove(name).is_some()
    }

    pub(crate) fn close_all(&mut self) {
        self.0.clear();
    }

    /// Sends some more rows of `f`: how many, or none at its end.
    pub(crate) fn send(
        &mut self,
        f: &mut Fetching,
        max: u64,
        (formats, style): (&[Format], &Style),
        sender: &mut Sender,
        out: &mut Output<'_>,
    ) -> Result<u64> {
        if let Some(taken) = &mut f.taken {
            return taken.send(max, (formats, style), sender, out);
        }
        let Some(c) = self.0.get_mut(&f.name) else {
            return Ok(0);
        };
        if max < f.left && max != ALL {
            let taken = c.take(f);
            c.failed |= taken.is_err();
            let taken = f.taken.insert(taken?);
            return taken.send(max, (formats, style), sender, out);
        }
        let sent = c.send(f, max, (formats, style), sender, out);
        c.failed |= sent.is_err();
        sent
    }
}

fn missing(name: &str) -> PgError {
    PgError::error(*b"34000", format!("cursor \"{name}\" does not exist"))
}

impl Session {
    /// `PerformCursorOpen`; `given` is its query if that was prepared, with parameters.
    pub(crate) async fn declare(&mut self, d: &Declare, given: Option<Text<'_>>) -> Result<Rows> {
        if !d.hold && !self.block.is_shared() {
            let e = "DECLARE CURSOR can only be used in transaction blocks";
            return fail(b"25P01", e);
        }
        let held = self.hold(size_of::<Cursor>() + d.query.text.len())?;
        let mark = self.block.mark();
        let started = self.start(given.unwrap_or(Text::Simple(&d.query.text)));
        let query = started.await.map_err(|e| e.moved(d.query.before))?;
        if self.cursors.0.contains_key(&*d.name) {
            return fail(b"42P03", format!("cursor \"{}\" already exists", d.name));
        }
        let cursor = Cursor {
            fields: match given {
                Some(Text::Prepared(plan, _)) => columns_of(plan).unwrap_or_default(),
                _ => query.fields(),
            },
            budget: query.budget.clone(),
            query: Mutex::new(Some(query)),
            mark: Some(mark),
            scroll: d.scroll != Some(false),
            hold: d.hold,
            binary: d.binary,
            failed: false,
            keeps: match d.scroll {
                None => Keeps::Few,
                Some(true) => Keeps::All,
                Some(false) => Keeps::None,
            },
            batches: VecDeque::new(),
            read: 0,
            at: 0,
            turned: Batch::empty(),
            kept: self.kept.reservation(),
            _held: held,
        };
        self.cursors
            .0
            .insert(d.name.as_str().into(), Box::new(cursor));
        Ok(Rows::kept(Batch::empty(), Tag::Plain("DECLARE CURSOR")))
    }

    /// `PerformPortalFetch`: the rows follow as they are sent.
    pub(crate) fn fetch(&mut self, f: &Fetch) -> Result<Rows> {
        self.lend();
        let Some(c) = self.cursors.0.get_mut(&*f.name) else {
            return Err(missing(&f.name).into());
        };
        if c.failed {
            return fail(b"55000", format!("portal \"{}\" cannot be run", f.name));
        }
        let went = c.go(f).and_then(|(n, back)| {
            // It fails before the client is told of columns, as where all rows are read first.
            if n > 0 && !back && !f.moves && c.at >= c.read {
                c.read()?;
            }
            Ok((n, back))
        });
        c.failed |= went.is_err();
        let ((left, back), binary) = (went?, c.binary);
        self.take_back();
        if f.moves {
            let tag = Tag::Wrote("MOVE", Some(left));
            return Ok(Rows::kept(Batch::empty(), tag));
        }
        let mut rows = Rows::kept(Batch::empty(), Tag::Wrote("FETCH", None));
        rows.fetches = true;
        rows.style = self.gucs.get().style.clone();
        rows.fetching = Some(Box::new(Fetching {
            name: f.name.as_str().into(),
            left,
            back,
            binary,
            taken: None,
        }));
        Ok(rows)
    }

    /// `PerformPortalClose`.
    pub(crate) fn close(&mut self, name: Option<&str>) -> Result<()> {
        match name {
            None => self.cursors.close_all(),
            Some(name) if self.cursors.close(name) => {}
            Some(name) => return Err(missing(name).into()),
        }
        Ok(())
    }

    /// `PreCommit_Portals`: cursors that outlive the transaction read what is left of their rows.
    fn hold_cursors(&mut self) -> Result<()> {
        let is_new = |c: &Cursor| c.hold && !c.failed && c.mark.is_some();
        if !self.cursors.0.values().any(|c| is_new(c)) {
            return Ok(());
        }
        self.lend();
        for c in self.cursors.0.values_mut().filter(|c| is_new(c)) {
            c.keep()?;
        }
        self.take_back();
        Ok(())
    }

    /// Those that a transaction which `committed` leaves, or a part of it that was undone.
    pub(crate) fn drop_cursors(&mut self, committed: bool) {
        if self.cursors.0.is_empty() {
            return;
        }
        let block = &self.block;
        self.cursors.0.retain(|_, c| {
            if committed && c.hold && !c.failed {
                c.mark = None;
            }
            c.mark.is_none_or(|mark| block.has(mark))
        });
    }

    /// Commits the statement's own transaction.
    pub(crate) async fn finish(&mut self) -> Result<()> {
        self.hold_cursors()?;
        let done = self.block.finish(&self.db.data, &mut self.gucs).await;
        self.drop_cursors(matches!(done, Ok(true)));
        done.map(drop)
    }

    /// `COMMIT` or `ROLLBACK`; true if it committed, and what to warn of.
    pub(crate) async fn end(
        &mut self,
        commit: bool,
        chain: bool,
    ) -> Result<(bool, Option<PgError>)> {
        let now = self.calls.statement();
        let held = match commit && !self.block.is_failed() {
            true => self.hold_cursors(),
            false => Ok(()),
        };
        let (commit, chain) = (commit && held.is_ok(), chain && held.is_ok());
        let (db, gucs) = (&self.db.data, &mut self.gucs);
        let end = self.block.end(commit, chain, db, gucs, now).await;
        self.drop_cursors(matches!(end, Ok((true, _))));
        held.and(end)
    }
}
