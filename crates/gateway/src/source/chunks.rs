//! The rows of a range, a chunk of them at a time, from the first to the last or back.

use std::ops::Bound;

use pscale_catalog::key;
use pscale_exec::Result;
use pscale_exec::memory::Reservation;
use pscale_store::{Chunk, blocking};
use pscale_txn::View;

use super::several::Several;
use super::{InGroup, slice};

/// The keys a scan that goes backwards looks back over at most, at once.
const BACK: usize = 1024;

/// A scan of the store, a chunk at a time.
pub(super) struct Chunks {
    pub(super) rows: InGroup,
    pub(super) view: View,
    lo: Bound<Vec<u8>>,
    hi: Bound<Vec<u8>>,
    pub(super) chunk: Chunk,
    pub(super) next: usize,
    begun: bool,
    /// What the chunk and the one asked for ahead take of the statement's memory, in a database
    /// spread over groups or of a partition. Elsewhere there is one chunk of a fixed size for each table.
    held: Option<Reservation>,
    /// The keys whose rows come after this range's, if it is one of several.
    rest: Option<Several>,
    /// It goes from the last row to the first.
    back: Option<Back>,
}

/// Where a scan that goes backwards stands. What it has not given yet is its range up to `hi`,
/// read in parts from the last one on, each forward.
struct Back {
    /// Where parts begin, the last one last; the last one is read next.
    starts: Vec<Bound<Vec<u8>>>,
    /// The first of them begins where the range does.
    whole: bool,
    /// The keys of the next part, about.
    keys: usize,
}

impl Default for Back {
    fn default() -> Self {
        Back {
            starts: Vec::new(),
            whole: false,
            keys: BACK,
        }
    }
}

/// The bound of what comes before `start`.
fn before(start: Bound<Vec<u8>>) -> Bound<Vec<u8>> {
    match start {
        Bound::Included(k) => Bound::Excluded(k),
        Bound::Excluded(k) => Bound::Included(k),
        Bound::Unbounded => Bound::Unbounded,
    }
}

impl Chunks {
    /// The rows of `range`, or those of several keys instead.
    pub(super) fn new(
        rows: InGroup,
        view: View,
        (lo, hi): key::KeyRange,
        held: Option<Reservation>,
        rest: Option<Several>,
    ) -> Self {
        Chunks {
            rows,
            view,
            lo,
            hi,
            chunk: Chunk::new(),
            next: 0,
            // The first of several keys comes as the next ones do.
            begun: rest.is_some(),
            held,
            rest,
            back: None,
        }
    }

    /// A scan of nothing yet, of the same view and memory, for [`Chunks::again`].
    pub(super) fn beside(&self) -> Chunks {
        let nothing = (Bound::Unbounded, Bound::Unbounded);
        let held = self.held.as_ref().map(Reservation::another);
        Chunks::new(self.rows.clone(), self.view, nothing, held, None)
    }

    /// Which way the ranges go that are asked for with [`Chunks::again`].
    pub(super) fn set_backward(&mut self, backward: bool) {
        self.back = backward.then(Back::default);
    }

    /// The place after row `i` of the chunk held, the way it goes: what [`Chunks::next`] is then.
    pub(super) fn after(&self, i: usize) -> usize {
        if self.is_backward() { i } else { i + 1 }
    }

    /// The row of the chunk held that comes at place `next`, if one does.
    pub(super) fn held_at(&self, next: usize) -> Option<usize> {
        match self.is_backward() {
            false => (next < self.chunk.len()).then_some(next),
            true => next.checked_sub(1),
        }
    }

    /// Scans `range` instead, from where it begins the way it goes.
    pub(super) fn again(&mut self, (lo, hi): key::KeyRange) {
        (self.lo, self.hi) = (lo, hi);
        self.chunk.restart();
        self.next = 0;
        self.begun = false;
    }

    /// Goes from the last row to the first from now on; asked before the first row.
    pub(super) fn turn(&mut self) {
        self.back = Some(Back::default());
        if let Some(rest) = &mut self.rest {
            rest.turn();
            self.next_key();
        }
    }

    /// The reader will likely stop after `rows` rows.
    pub(super) fn expect(&mut self, rows: usize) {
        match &mut self.back {
            // Some of the keys may have no row any more.
            Some(back) => back.keys = rows.saturating_add(16).min(BACK),
            None => self.chunk.expect(rows),
        }
        if let Some(rest) = &mut self.rest {
            rest.expect(rows);
        }
    }

    /// Nobody reads the rows' keys.
    pub(super) fn keyless(mut self) -> Self {
        self.chunk.keyless();
        self
    }

    pub(super) fn is_backward(&self) -> bool {
        self.back.is_some()
    }

    /// How many rows it has, about, of which `given` were given: of several keys those that were read
    /// tell of the others.
    pub(super) fn weigh(&self, given: usize) -> Result<Option<usize>> {
        let (begun, all) = self.rest.as_ref().map_or((1, 1), Several::given);
        if self.rest.as_ref().is_some_and(Several::is_together) {
            // Those in the chunk are of keys that were read, too.
            let read = given + self.chunk.len() - self.next;
            return Ok(Some(read * all / begun.max(1)));
        }
        if begun > 1 {
            return Ok(Some(given * all / begun));
        }
        let one = self.rows.weigh(slice(&self.lo), slice(&self.hi))?;
        Ok(one.map(|w| w.keys * all))
    }

    /// Reads the part before what was given; false if there is none.
    fn part_before(&mut self, back: &mut Back) -> Result<bool> {
        // Many parts, or keys, may have no row.
        self.rows.stop.interrupt.check()?;
        if back.starts.is_empty() {
            if back.whole {
                return Ok(false);
            }
            let start = self
                .rows
                .tail(slice(&self.lo), slice(&self.hi), back.keys)?;
            back.whole = start.is_none();
            let start = start.map_or_else(|| self.lo.clone(), Bound::Included);
            back.starts.push(start);
            back.keys = (back.keys * 4).min(BACK);
        }
        let from = back.starts.last().cloned().unwrap_or(Bound::Unbounded);
        self.chunk.restart();
        self.read(Some(&from))?;
        // A part of more than a chunk is read once to find where its chunks begin.
        while let Some(last) = self.chunk.last() {
            if matches!(&self.hi, Bound::Included(end) if end == last) {
                // Full with the last row there is.
                break;
            }
            back.starts.push(Bound::Excluded(last.to_vec()));
            self.read(Some(&from))?;
        }
        self.next = self.chunk.len();
        self.hi = before(back.starts.pop().unwrap_or(Bound::Unbounded));
        Ok(true)
    }

    /// The row before the last one given, by its number in the chunk held.
    fn step_back(&mut self, back: &mut Back) -> Result<Option<usize>> {
        while self.next == 0 {
            let first = !std::mem::replace(&mut self.begun, true);
            let mut read = || self.part_before(back);
            if !(if first { read() } else { blocking(read) })? {
                if !self.next_key() {
                    return Ok(None);
                }
                back.whole = false;
            }
        }
        self.next -= 1;
        Ok(Some(self.next))
    }

    /// Goes on to the rows of the next of its keys; false once there is none.
    fn next_key(&mut self) -> bool {
        let Some(k) = self.rest.as_mut().and_then(Several::next) else {
            return false;
        };
        let range = key::all(k);
        self.again(range);
        true
    }

    /// Goes on to the rows of the next of its keys, several together unless they have many; false
    /// once there is none.
    fn next_keys(&mut self) -> Result<bool> {
        // Many keys may have no row.
        self.rows.stop.interrupt.check()?;
        self.reserve()?;
        if let Some(rest) = &mut self.rest
            && rest.read(&self.rows, self.view, &mut self.chunk)?
        {
            self.next = 0;
            return self.keep().map(|()| true);
        }
        Ok(self.next_key())
    }

    /// Before a chunk is read, and after.
    fn reserve(&mut self) -> Result<()> {
        match &mut self.held {
            Some(held) if held.bytes() < Chunk::BYTES => held.resize(Chunk::BYTES),
            _ => Ok(()),
        }
    }

    fn keep(&mut self) -> Result<()> {
        let held = self.held.as_mut();
        held.map_or(Ok(()), |held| held.resize(self.chunk.held()))
    }

    /// The next chunk of the scan that starts at `from`, or where the range does.
    fn read(&mut self, from: Option<&Bound<Vec<u8>>>) -> Result<()> {
        self.reserve()?;
        let (lo, hi) = (slice(from.unwrap_or(&self.lo)), slice(&self.hi));
        self.rows.scan(self.view, lo, hi, &mut self.chunk)?;
        if let Some(rest) = &mut self.rest {
            rest.scanned(self.chunk.len(), self.chunk.bytes());
        }
        self.keep()
    }

    /// The next row's number in the chunk held.
    pub(super) fn advance(&mut self) -> Result<Option<usize>> {
        if let Some(mut back) = self.back.take() {
            let row = self.step_back(&mut back);
            self.back = Some(back);
            return row;
        }
        while self.next == self.chunk.len() {
            if self.begun && !self.chunk.more() {
                if self.next_keys()? {
                    continue;
                }
                return Ok(None);
            }
            self.rows.stop.interrupt.check()?;
            let first = !std::mem::replace(&mut self.begun, true);
            self.next = 0;
            let mut read = || self.read(None);
            // A scan past its first chunk is long.
            if first { read() } else { blocking(read) }?;
        }
        self.next += 1;
        Ok(Some(self.next - 1))
    }

    /// Whether [`Chunks::lend`] gives many rows at once. Not while others wait for the store, as its
    /// chunks are a few rows then, and not those of several keys, which may have a row each: a
    /// batch is made of several chunks.
    pub(super) fn lends(&self) -> bool {
        self.rest.is_none() && !self.chunk.is_short()
    }

    /// Adds the next rows of one chunk to `out`, `max` at most.
    pub(super) fn lend<'a>(&'a mut self, max: usize, out: &mut Vec<&'a [u8]>) -> Result<()> {
        if max == 0 {
            return Ok(());
        }
        let Some(first) = self.advance()? else {
            return Ok(());
        };
        if self.back.is_some() {
            self.next = (first + 1).saturating_sub(max);
            let from = out.len();
            self.chunk.values(self.next..first + 1, out);
            out[from..].reverse();
        } else {
            self.next = self.chunk.len().min(first.saturating_add(max));
            self.chunk.values(first..self.next, out);
        }
        Ok(())
    }

    /// Goes on over the next rows, `max` at most, of one chunk; how many, none only at the end.
    pub(super) fn pass(&mut self, max: usize) -> Result<usize> {
        if max == 0 || self.advance()?.is_none() {
            return Ok(0);
        }
        let left = match self.back {
            Some(_) => self.next,
            None => self.chunk.len() - self.next,
        };
        let more = left.min(max - 1);
        match self.back {
            Some(_) => self.next -= more,
            None => self.next += more,
        }
        Ok(1 + more)
    }

    /// Holds no page of the cache until the next row is asked for, which may be long.
    pub(super) fn pause(&mut self) {
        self.chunk.pause();
    }

    /// Ends the scan with the chunk held and gives the rest of it in parts, each a scan of its
    /// own; none if it is short.
    pub(super) fn split(&mut self) -> Result<Vec<Chunks>> {
        let last = match self.chunk.last() {
            Some(last) if self.rest.is_none() && self.back.is_none() => last.to_vec(),
            _ => return Ok(Vec::new()),
        };
        let hi = self.hi.as_ref().map(Vec::as_slice);
        let cuts = blocking(|| self.rows.cuts(Bound::Excluded(&last), hi))?;
        if cuts.is_empty() {
            return Ok(Vec::new());
        }
        self.chunk.end();
        let mut lo = last;
        let ends = cuts.into_iter().map(Bound::Included);
        let parts = ends.chain([self.hi.clone()]);
        Ok(parts
            .map(|hi| {
                let next = match &hi {
                    Bound::Included(end) | Bound::Excluded(end) => end.clone(),
                    Bound::Unbounded => Vec::new(),
                };
                Chunks {
                    rows: self.rows.clone(),
                    view: self.view,
                    lo: Bound::Excluded(std::mem::replace(&mut lo, next)),
                    hi,
                    chunk: Chunk::whole(),
                    next: 0,
                    begun: false,
                    held: self.held.as_ref().map(Reservation::another),
                    rest: None,
                    back: None,
                }
            })
            .collect())
    }
}
