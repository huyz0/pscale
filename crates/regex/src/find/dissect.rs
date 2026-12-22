//! Where the groups of a match are: the `dissect` functions of Postgres's
//! `regexec.c`.

use super::{Matched, Search, Span};
use crate::Error;
use crate::chars::{before, count};
use crate::parse::{Op, SHORTER};

impl Search<'_> {
    /// Finds the groups of a node in its match; false if a back reference
    /// says it is none. The groups below it are unknown before, and after
    /// if it is none.
    pub(super) fn dissect(&mut self, node: usize, start: usize, end: usize) -> Matched {
        self.on.check()?;
        let program = self.on.program;
        let n = &program.nodes[node];
        let found = match (n.op, &n.children[..]) {
            (Op::Backref { group, min, max }, _) => self.is_backref(group, (min, max), start, end),
            (Op::Cat, &[left, right]) => self.dissect_cat(left, right, start, end)?,
            (Op::Or, branches) => self.dissect_or(branches, start, end)?,
            (Op::Repeat { min, max }, &[child]) => {
                let times = (min.into(), max.map(usize::from));
                self.dissect_repeat(child, times, start, end)?
            }
            (Op::Group, &[child]) => self.dissect(child, start, end)?,
            _ => true,
        };
        if let Some(group) = n.group.filter(|_| found) {
            self.groups[group] = Some(Span { start, end });
        }
        Ok(found)
    }

    /// Forgets the groups below a node.
    fn forget(&mut self, node: usize) {
        let n = &self.on.program.nodes[node];
        if let Some(group) = n.group {
            self.groups[group] = None;
        }
        for child in &n.children {
            self.forget(*child);
        }
    }

    /// Tries where the left part ends, the longest first or the shortest,
    /// as it prefers.
    fn dissect_cat(&mut self, left: usize, right: usize, start: usize, end: usize) -> Matched {
        let shorter = self.flags(left) & SHORTER != 0;
        let (mut min, mut max) = (start, end);
        loop {
            let mid = self.longest_or_shortest(left, start, min, max, shorter)?;
            let Some(mid) = mid else { return Ok(false) };
            if self.is_whole(right, mid, end)? && self.dissect(left, start, mid)? {
                if self.dissect(right, mid, end)? {
                    return Ok(true);
                }
                self.forget(left);
            }
            if mid == if shorter { end } else { start } {
                return Ok(false);
            }
            match shorter {
                true => min = self.after(mid),
                false => max = before(self.on.text, mid),
            }
        }
    }

    fn dissect_or(&mut self, branches: &[usize], start: usize, end: usize) -> Matched {
        for branch in branches {
            if self.is_whole(*branch, start, end)? && self.dissect(*branch, start, end)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether the text is what a group matched, repeated (`cbrdissect`).
    fn is_backref(
        &self,
        group: usize,
        (min, max): (u16, Option<u16>),
        start: usize,
        end: usize,
    ) -> bool {
        let Some(span) = self.groups[group] else {
            return false;
        };
        let (len, whole) = (span.end - span.start, end - start);
        if len == 0 {
            return whole == 0;
        }
        let times = whole / len;
        whole % len == 0
            && times >= usize::from(min)
            && max.is_none_or(|max| times <= usize::from(max))
            && (0..times).all(|n| self.same(span, start + n * len))
    }

    /// Whether more than `n` characters are between; `n` is small.
    fn longer(&self, start: usize, end: usize, n: usize) -> bool {
        end - start > 4 * n || count(&self.on.text[start..end]) > n
    }

    /// Tries where each repeat ends (`citerdissect`, `creviterdissect`).
    fn dissect_repeat(
        &mut self,
        child: usize,
        (min, max): (usize, Option<usize>),
        start: usize,
        end: usize,
    ) -> Matched {
        let shorter = self.flags(child) & SHORTER != 0;
        if shorter && min == 0 && start == end {
            return Ok(true);
        }
        let least = min.max(1);
        // Each has a character in it, unless there must be more.
        let chars = count(&self.on.text[start..end]);
        let most = max.map_or(chars, |max| max.min(chars)).max(least);
        let found = match shorter {
            true => self.repeat_short(child, (least, most), start, end)?,
            false => self.repeat_long(child, (least, most), start, end)?,
        };
        // None at all is the last way to match nothing.
        Ok(found || (min == 0 && start == end))
    }

    /// Dissects the repeats after the first `verified`; `None` if they all
    /// match, or the one that does not.
    fn verify(
        &mut self,
        child: usize,
        ends: &[usize],
        verified: &mut usize,
    ) -> Result<Option<usize>, Error> {
        for i in *verified + 1..ends.len() {
            // Only the last one's groups count.
            self.forget(child);
            if !self.dissect(child, ends[i - 1], ends[i])? {
                return Ok(Some(i));
            }
            *verified = i;
        }
        Ok(None)
    }

    fn repeat_long(
        &mut self,
        child: usize,
        (least, most): (usize, usize),
        start: usize,
        end: usize,
    ) -> Matched {
        // Where each repeat ends, after where the first begins.
        let mut ends = vec![start];
        let (mut verified, mut limit) = (0, end);
        loop {
            let k = ends.len();
            let last = ends[k - 1];
            if let Some(at) = self.longest(child, last, limit)? {
                ends.push(at);
                verified = verified.min(k - 1);
                // An empty one only helps to reach the least there must be.
                let empty = at == last && (k >= least || self.longer(at, end, least - k));
                if at != end && k >= most {
                    ends.pop();
                } else if at != end && !empty {
                    limit = end;
                    continue;
                } else if at == end && k >= least {
                    match self.verify(child, &ends, &mut verified)? {
                        None => return Ok(true),
                        Some(bad) => ends.truncate(bad + 1),
                    }
                }
            }
            // The last one that can be shorter is.
            loop {
                let Some(at) = ends.pop() else {
                    return Ok(false);
                };
                let k = ends.len();
                let Some(&last) = ends.last() else {
                    return Ok(false);
                };
                if at > last {
                    limit = before(self.on.text, at);
                    let needed = k < least && !self.longer(last, end, least - k);
                    if limit > last || needed {
                        break;
                    }
                }
            }
        }
    }

    fn repeat_short(
        &mut self,
        child: usize,
        (least, most): (usize, usize),
        start: usize,
        end: usize,
    ) -> Matched {
        let mut ends = vec![start];
        let (mut verified, mut limit) = (0, start);
        loop {
            let k = ends.len();
            let last = ends[k - 1];
            let empty = limit == last && limit != end;
            if empty && (k >= least || self.longer(limit, end, least - k)) {
                limit = self.after(limit);
            }
            if k >= most {
                limit = end;
            }
            if let Some(at) = self.longest_or_shortest(child, last, limit, end, true)? {
                ends.push(at);
                verified = verified.min(k - 1);
                if at != end && k >= most {
                    ends.pop();
                } else if at != end {
                    limit = at;
                    continue;
                } else if k >= least {
                    match self.verify(child, &ends, &mut verified)? {
                        None => return Ok(true),
                        Some(bad) => ends.truncate(bad + 1),
                    }
                }
            }
            // The last one that can be longer is.
            loop {
                let Some(at) = ends.pop() else {
                    return Ok(false);
                };
                if ends.is_empty() {
                    return Ok(false);
                }
                if at < end {
                    limit = self.after(at);
                    break;
                }
            }
        }
    }
}
