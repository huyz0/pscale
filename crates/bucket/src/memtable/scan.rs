//! A scan of the memtable.

use std::ops::ControlFlow;

use pscale_clock::Timestamp;

use super::rows::Merged;
use super::sheets::Rows;
use super::{AHEAD, Chains, Entry, Slot, ask_newest, ask_place, seen};

/// A scan that ends within so many entries asks for none.
const SHORT_SCAN: usize = 4;

/// The entries of a key range at a timestamp ([`Memtable::scan_versions`](super::Memtable::scan_versions)).
#[derive(Debug)]
pub struct ScanVersions<'a> {
    keys: Merged<'a, Steps<'a>>,
    ts: Timestamp,
}

/// The keys of the tree in a range.
#[derive(Debug)]
struct Steps<'a> {
    range: Chains<'a>,
    /// Once it is more than a few entries long, the next ones: their places in the tree are
    /// asked for as they come in, and what those point to [`AHEAD`] entries before it is given.
    next: [Option<Slot<'a>>; 2 * AHEAD],
    given: usize,
}

impl<'a> Iterator for Steps<'a> {
    type Item = Slot<'a>;

    #[inline]
    fn next(&mut self) -> Option<Slot<'a>> {
        if self.given < SHORT_SCAN {
            if self.given == 0 {
                self.range
                    .beside()
                    .iter()
                    .take(SHORT_SCAN)
                    .for_each(ask_newest);
            }
            self.given += 1;
            return self.range.next();
        }
        if self.given == SHORT_SCAN {
            self.look_ahead();
        }
        let at = self.given % self.next.len();
        self.given += 1;
        if let Some(slot) = self.next[(at + AHEAD) % self.next.len()] {
            ask_newest(slot);
        }
        let new = self.range.next();
        new.into_iter().for_each(ask_place);
        std::mem::replace(&mut self.next[at], new)
    }
}

impl Steps<'_> {
    /// Fills `next`, the entry to give first where [`Steps::next`] goes on.
    #[inline(never)]
    fn look_ahead(&mut self) {
        let len = self.next.len();
        for (i, slot) in self.range.by_ref().take(len).enumerate() {
            ask_place(slot);
            self.next[(SHORT_SCAN + i) % len] = Some(slot);
        }
        let first = self.next[SHORT_SCAN..].iter().take(AHEAD);
        first.flatten().for_each(|&slot| ask_newest(slot));
    }
}

impl<'a> ScanVersions<'a> {
    pub(super) fn new(range: Chains<'a>, rows: Rows<'a>, ts: Timestamp) -> Self {
        let steps = Steps {
            range,
            next: [None; 2 * AHEAD],
            given: 0,
        };
        ScanVersions {
            keys: Merged::new(steps, rows),
            ts,
        }
    }

    /// See [`Merged::visit`](crate::Merged::visit).
    #[inline]
    pub(crate) fn visit(
        &mut self,
        mut visit: impl FnMut(&'a [u8], Option<&'a [u8]>, bool) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        while !self.keys.is_tree() {
            if let Some((held, from, to)) = self.keys.stretch() {
                let is_seen = held.ts <= self.ts;
                for (i, (key, value)) in held.sheet.rows(from, to).enumerate() {
                    if visit(key, is_seen.then_some(value), is_seen).is_break() {
                        self.keys.rows.at = from + i + 1;
                        return ControlFlow::Break(());
                    }
                }
                self.keys.rows.at = to;
                continue;
            }
            let Some(k) = self.keys.next() else {
                return ControlFlow::Continue(());
            };
            let version = k.visible(self.ts);
            visit(k.key, version.and_then(|v| v.value), version.is_some())?;
        }
        for (key, chain) in self.keys.tree.by_ref() {
            let version = seen(chain, self.ts);
            let value = version.and_then(|v| v.value.as_deref());
            visit(key, value, version.is_some())?;
        }
        ControlFlow::Continue(())
    }
}

impl<'a> Iterator for ScanVersions<'a> {
    type Item = Entry<'a>;

    #[inline]
    fn next(&mut self) -> Option<Entry<'a>> {
        Some(self.keys.next()?.entry(self.ts))
    }
}
