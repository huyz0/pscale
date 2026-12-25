//! Aggregates over frames that keep the rows they may need again: `min` and `max` of frames that
//! move, those that gather their values, and all where a frame leaves rows out.

use super::framed::{Framed, Reads, Results};
use super::gather::{Gathered, gathers};
use super::state::State;
use crate::batch::{Column, Sel, Values};
use crate::error::{ExecError, Result};
use crate::expr::{AggFunc, Expr};
use crate::memory::Reservation;
use crate::ops::Context;
use crate::ops::order::compare_at;
use crate::ops::window::{Hole, Span};
use crate::plan::SortKey;

/// How many rows of frames are put side by side to be aggregated together.
const TOGETHER: usize = 16_384;

/// Rows between two looks at whether the query is to stop.
const LOOK: i64 = 1 << 18;

impl Framed {
    /// `min` and `max` of frames that move: the queue has the rows of the frame that none after
    /// them beats, so that the first is the answer. Of equal ones that is the last, as Postgres
    /// has it.
    pub(super) fn extremes(
        &mut self,
        reads: &Reads<'_>,
        frames: &[Span],
        cx: &Context<'_>,
        work: &mut Reservation,
    ) -> Result<Column> {
        let c = reads.arg.expect("it has an argument");
        let index = |row: i64| (row - reads.base) as usize;
        let max = self.agg.func == AggFunc::Max;
        let key = SortKey::asc(Expr::Column(0));
        let beats = |a: i64, b: i64| {
            let order = match &c.values {
                Values::I32(v) => v[index(a)].cmp(&v[index(b)]),
                Values::I64(v) => v[index(a)].cmp(&v[index(b)]),
                _ => compare_at(c, index(a), c, index(b), &key),
            };
            if max { order.is_ge() } else { order.is_le() }
        };
        let mut picks = Vec::with_capacity(frames.len());
        for f in frames {
            if f.from >= self.at.to || f.from < self.at.from || f.to < self.at.to {
                self.queue.clear();
                self.at = Span {
                    from: f.from,
                    to: f.from,
                };
            }
            for row in self.at.to..f.to {
                if row % LOOK == 0 {
                    cx.check()?;
                }
                if c.is_valid(index(row)) {
                    while self.queue.back().is_some_and(|&b| beats(row, b)) {
                        self.queue.pop_back();
                    }
                    if self.queue.len() == self.queue.capacity() {
                        work.grow(8 * self.queue.len().max(4))?;
                    }
                    self.queue.push_back(row);
                }
            }
            while self.queue.front().is_some_and(|&b| b < f.from) {
                self.queue.pop_front();
            }
            self.at = *f;
            let best = self.queue.front();
            picks.push(best.map_or(Column::NO_ROW, |&b| index(b) as u32));
        }
        c.pick(&picks)
    }

    /// The aggregates that gather values, of frames without holes. The rows that have a value are
    /// noted once as frames come to them, so that the others cost nothing in each frame, and
    /// frames of the same values have one result.
    pub(super) fn gathered(
        &mut self,
        reads: &Reads<'_>,
        frames: &[Span],
        cx: &Context<'_>,
        work: &mut Reservation,
    ) -> Result<Results> {
        self.counted.drain(..self.passed);
        self.passed = 0;
        let spans = frames.iter().map(|f| self.count(reads, *f, cx, work));
        let spans: Vec<(usize, usize)> = spans.collect::<Result<_>>()?;
        let counted = std::mem::take(&mut self.counted);
        let result = self.results(reads, (&counted, &spans), cx, work);
        self.counted = counted;
        result
    }

    /// Where in `counted` the rows of `f` are that have a value.
    fn count(
        &mut self,
        reads: &Reads<'_>,
        f: Span,
        cx: &Context<'_>,
        work: &mut Reservation,
    ) -> Result<(usize, usize)> {
        if f.from < self.at.from || f.from > self.at.to || f.to < self.at.to {
            // Those counted stay where they are, for the frames before.
            self.passed = self.counted.len();
            self.at = Span {
                from: f.from,
                to: f.from,
            };
        }
        let valued = match self.agg.func {
            AggFunc::StringAgg => reads.arg.and_then(|c| c.validity.as_ref()),
            _ => reads.mask.and_then(|c| c.validity.as_ref()),
        };
        for row in self.at.to..f.to {
            if row % LOOK == 0 {
                cx.check()?;
            }
            if valued.is_none_or(|v| v.get((row - reads.base) as usize)) {
                if self.counted.len() == self.counted.capacity() {
                    work.grow(8 * self.counted.len().max(4))?;
                }
                self.counted.push(row);
            }
        }
        while self.counted.get(self.passed).is_some_and(|&r| r < f.from) {
            self.passed += 1;
        }
        self.at = f;
        Ok((self.passed, self.counted.len()))
    }

    /// The results for the rows `counted` in each of `spans`.
    fn results(
        &mut self,
        reads: &Reads<'_>,
        (counted, spans): (&[i64], &[(usize, usize)]),
        cx: &Context<'_>,
        work: &mut Reservation,
    ) -> Result<Results> {
        // Rows that are counted are told by the first and the last.
        let ends = |(from, to): (usize, usize)| match from < to {
            true => Some((counted[from], counted[to - 1])),
            false => None,
        };
        let mut out = Column::with_capacity(self.ty, 0)?;
        let mut k = 0;
        while k < spans.len() {
            cx.check()?;
            if let Some((key, last)) = &self.last {
                let same = spans[k..].iter().take_while(|s| ends(**s) == *key).count();
                if same > 0 {
                    work.grow(same * last.heap_bytes())?;
                    out.extend_from(last, Sel::Some(&vec![0; same]))?;
                    k += same;
                    continue;
                }
            }
            // Different ones side by side, and which of them each frame has.
            let (mut groups, mut of, mut rows): (Vec<_>, Vec<u32>, _) = (Vec::new(), Vec::new(), 0);
            for s in &spans[k..] {
                if groups.last().is_none_or(|g| ends(*g) != ends(*s)) {
                    if !groups.is_empty() && rows + s.1 - s.0 > TOGETHER {
                        break;
                    }
                    rows += s.1 - s.0;
                    groups.push(*s);
                }
                of.push(groups.len() as u32 - 1);
            }
            let mut made = self.gather_groups(reads, counted, &groups, cx, work);
            if made.is_err() && groups.len() > 1 {
                // One of them fails: they are taken one by one up to it.
                groups.truncate(1);
                of.retain(|g| *g == 0);
                made = self.gather_groups(reads, counted, &groups, cx, work);
            }
            let made = match made {
                Ok(made) => made,
                Err(e) => return Ok((out, Some((k, e)))),
            };
            work.grow(made.heap_bytes() + made.gather_bytes(&of))?;
            out.extend_from(&made, Sel::Some(&of))?;
            k += of.len();
            let last = groups.len() - 1;
            self.last = Some((ends(groups[last]), made.gather(&[last as u32])));
        }
        Ok((out, None))
    }

    fn gather_groups(
        &mut self,
        reads: &Reads<'_>,
        counted: &[i64],
        groups: &[(usize, usize)],
        cx: &Context<'_>,
        work: &mut Reservation,
    ) -> Result<Column> {
        let rows: usize = groups.iter().map(|g| g.1 - g.0).sum();
        let mut held = work.another();
        self.room(rows, &mut held)?;
        for (group, &(from, to)) in groups.iter().enumerate() {
            let rows = counted[from..to].iter().map(|r| (r - reads.base) as u32);
            self.ids.extend(rows);
            self.gid.resize(self.ids.len(), group as u32);
        }
        self.group(reads, groups.len(), cx, held)
    }

    /// Any aggregate of frames that leave rows out.
    pub(super) fn copied(
        &mut self,
        reads: &Reads<'_>,
        frames: &[Span],
        holes: &[Hole],
        cx: &Context<'_>,
        work: &mut Reservation,
    ) -> Result<Results> {
        let mut out = Column::with_capacity(self.ty, 0)?;
        let mut k = 0;
        while k < frames.len() {
            cx.check()?;
            let (mut end, mut rows) = (k, 0);
            while end < frames.len() && (end == k || rows < TOGETHER) {
                rows += (frames[end].to - frames[end].from) as usize;
                end += 1;
            }
            let mut made = self.copy_frames(reads, &frames[k..end], &holes[k..end], cx, work);
            if made.is_err() && end > k + 1 {
                // One of them fails: they are taken one by one up to it.
                end = k + 1;
                made = self.copy_frames(reads, &frames[k..end], &holes[k..end], cx, work);
            }
            let made = match made {
                Ok(made) => made,
                Err(e) => return Ok((out, Some((k, e)))),
            };
            work.grow(made.heap_bytes())?;
            out.extend_range(&made, 0, end - k)?;
            k = end;
        }
        Ok((out, None))
    }

    fn copy_frames(
        &mut self,
        reads: &Reads<'_>,
        frames: &[Span],
        holes: &[Hole],
        cx: &Context<'_>,
        work: &mut Reservation,
    ) -> Result<Column> {
        let rows: i64 = frames.iter().map(|f| f.to - f.from).sum();
        let mut held = work.another();
        self.room(rows as usize, &mut held)?;
        for (group, (f, h)) in frames.iter().zip(holes).enumerate() {
            let mut take = |from: i64, to: i64| {
                for row in from..to {
                    let i = (row - reads.base) as usize;
                    if reads.mask.is_none_or(|m| m.is_valid(i)) {
                        self.ids.push(i as u32);
                        self.gid.push(group as u32);
                    }
                }
            };
            take(f.from, f.to.min(h.rows.from));
            if (f.from..f.to).contains(&h.but) {
                take(h.but, h.but + 1);
            }
            take(f.from.max(h.rows.to), f.to);
        }
        self.group(reads, frames.len(), cx, held)
    }

    /// Empties the lists of rows and makes room in them for `rows`.
    pub(super) fn room(&mut self, rows: usize, held: &mut Reservation) -> Result<()> {
        self.ids.clear();
        self.gid.clear();
        held.grow(8 * rows.saturating_sub(self.ids.capacity()))?;
        self.ids.reserve(rows);
        self.gid.reserve(rows);
        Ok(())
    }

    /// The results of `groups` groups of the rows in `ids`, which are copied.
    fn group(
        &mut self,
        reads: &Reads<'_>,
        groups: usize,
        cx: &Context<'_>,
        mut held: Reservation,
    ) -> Result<Column> {
        let (ids, gid) = (&mut self.ids, &self.gid);
        let n = ids.len();
        let all = || reads.arg.into_iter().chain(reads.second);
        held.grow(all().map(|c| c.gather_bytes(ids)).sum())?;
        let columns: Vec<Column> = all().map(|c| c.gather(ids)).collect();
        ids.clear();
        ids.extend(0..n as u32);
        let kind = self.types.first().map(|t| t.kind);
        if gathers(&self.agg, kind) {
            let args = self.agg.arg.iter().chain(&self.agg.second);
            let args: Vec<&Expr> = args.collect();
            let mut all = Gathered::new(&self.agg, &args, &self.types)?;
            let columns: Vec<_> = columns.iter().map(Some).collect();
            all.add(&columns, ids, gid, &mut |n| held.grow(n))?;
            all.seal(groups, &mut |n| held.grow(n))?;
            let budget = held.budget().clone();
            let got = all.finish(0, groups, &[], self.ty, &cx.env, &budget)?;
            return got.ok_or_else(|| ExecError::unsupported("this aggregate over a window"));
        }
        let mut state = State::new(self.agg.func, self.types.first().copied())?;
        let strings = columns.first().map_or(0, |c| match &c.values {
            Values::Bytes { data, .. } => data.len(),
            _ => 0,
        });
        state.reserve(groups, strings, n, &mut |n| held.grow(n))?;
        state.resize(groups);
        state.update(columns.first(), columns.get(1), ids, gid)?;
        state.finish(0, groups, self.ty)
    }
}
