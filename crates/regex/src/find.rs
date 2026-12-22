//! The search for a match, and where its groups are: ports of `find`,
//! `cfind` and the `dissect` functions of Postgres's `regexec.c`.
//!
//! An automaton finds a match, and the tree of the pattern takes it apart:
//! each node asks the automata of its children which part of the text is
//! whose, and tries another way only if a back reference below it fails.

mod dissect;

use crate::chars::{before, width};
use crate::dfa::{Automata, Machine};
use crate::nfa::Program;
use crate::parse::{BACKR, Op, SHORTER, parse};
use crate::{Error, Flags};

/// Where a match, or a group of it, is: the bytes from `start` to `end`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    /// Where it begins.
    pub start: usize,
    /// Where what follows it begins.
    pub end: usize,
}

/// A pattern ready to match, with what it has learnt from texts so far.
#[derive(Debug)]
pub struct Regex {
    pub(crate) program: Program,
    automata: Automata,
    groups: Vec<Option<Span>>,
    nosub: bool,
    /// The bytes of what does not grow.
    fixed: usize,
}

impl Regex {
    /// Reads a pattern. It ends with [`Error::Stopped`] soon after `halt`
    /// says so.
    pub fn new(pattern: &str, flags: Flags, halt: &dyn Fn() -> bool) -> Result<Regex, Error> {
        if pattern.chars().count() > crate::nfa::LONGEST {
            return Err(Error::TooBig);
        }
        let chars: Vec<u32> = pattern.chars().map(u32::from).collect();
        let program = Program::new(parse(&chars, flags)?, halt)?;
        let groups = vec![None; program.groups + 1];
        Ok(Regex {
            fixed: program.size() + size_of_val(&groups[..]),
            groups,
            automata: Automata::default(),
            nosub: flags.has(Flags::NOSUB),
            program,
        })
    }

    /// How many groups it has.
    pub fn groups(&self) -> usize {
        self.program.groups
    }

    /// Bytes on the heap, about. It grows as texts are searched, to the
    /// size of the pattern and 256 KiB between searches.
    pub fn size(&self) -> usize {
        self.fixed + self.automata.size()
    }

    /// The searches of one text; they end with [`Error::Stopped`] soon
    /// after `halt` says so.
    pub fn search<'a>(&'a mut self, text: &'a str, halt: &'a dyn Fn() -> bool) -> Search<'a> {
        self.automata.new_text(&self.program);
        Search {
            nosub: self.nosub,
            groups: &mut self.groups,
            on: Machine {
                program: &self.program,
                text: text.as_bytes(),
                automata: &mut self.automata,
                halt,
            },
        }
    }
}

/// A pattern on a text.
pub struct Search<'a> {
    pub(crate) on: Machine<'a>,
    /// Where the whole match and each group are.
    groups: &'a mut [Option<Span>],
    nosub: bool,
}

impl Drop for Search<'_> {
    fn drop(&mut self) {
        self.on.automata.trim();
    }
}

type Matched = Result<bool, Error>;

impl Search<'_> {
    /// Whether it matches anywhere.
    pub fn is_match(&mut self) -> Matched {
        self.find(0, &mut [])
    }

    /// Finds the first match that begins at byte `from` or later; `spans`
    /// are then the match and its groups. Fewer spans are less work.
    /// Without groups ([`Flags::NOSUB`]) only the first is told.
    pub fn find(&mut self, from: usize, spans: &mut [Option<Span>]) -> Matched {
        spans.fill(None);
        if from > self.on.text.len() {
            return Ok(false);
        }
        let program = self.on.program;
        let backrefs = self.flags(program.root) & BACKR != 0;
        let found = match (program.literal, &program.first) {
            _ if backrefs => self.find_backrefs(from)?,
            (Some(len), Some(first)) => {
                let found = first.find(&self.on.text[from..]).map(|at| from + at);
                found.map(|start| (start, start + len))
            }
            _ => self.find_plain(from, spans.is_empty())?,
        };
        let Some((start, end)) = found else {
            return Ok(false);
        };
        if let Some(whole) = spans.first_mut() {
            *whole = Some(Span { start, end });
        }
        if spans.len() > 1 && !self.nosub && program.has_tree() {
            if !backrefs {
                self.groups.fill(None);
                self.dissect(program.root, start, end)?;
            }
            for (to, from) in spans.iter_mut().zip(&*self.groups).skip(1) {
                *to = *from;
            }
        }
        Ok(true)
    }

    fn flags(&self, node: usize) -> u8 {
        self.on.program.nodes[node].flags
    }

    /// A pattern without back references; `any` place will do.
    fn find_plain(&mut self, from: usize, any: bool) -> Result<Option<(usize, usize)>, Error> {
        let Some((open, close)) = self.on.search(from)? else {
            return Ok(None);
        };
        if any {
            return Ok(Some((open, close)));
        }
        let root = self.on.program.root;
        let shorter = self.flags(root) & SHORTER != 0;
        let mut start = open;
        while start <= close {
            self.on.check()?;
            let end = match shorter {
                true => self.on.shortest(root, start, start, self.on.text.len())?,
                false => self.on.longest(root, start, self.on.text.len())?,
            };
            if let Some(end) = end {
                return Ok(Some((start, end)));
            }
            start = self.after(start);
        }
        // Not reached: the search found one.
        Ok(None)
    }

    /// Where the character after the one at `at` is; past the end there is
    /// one more place.
    fn after(&self, at: usize) -> usize {
        match at < self.on.text.len() {
            true => at + width(self.on.text, at),
            false => at + 1,
        }
    }

    /// A pattern whose matches may not be, for what a group matched is not
    /// what a reference to it did (`cfindloop`).
    fn find_backrefs(&mut self, from: usize) -> Result<Option<(usize, usize)>, Error> {
        let root = self.on.program.root;
        let shorter = self.flags(root) & SHORTER != 0;
        let len = self.on.text.len();
        self.groups.fill(None);
        let mut close = from;
        loop {
            let Some(range) = self.on.search(close)? else {
                return Ok(None);
            };
            let mut start = range.0;
            close = range.1;
            while start <= close {
                let (mut min, mut max) = (start, len);
                loop {
                    let end = match shorter {
                        true => self.longest_or_shortest(root, start, min, max, true)?,
                        false => self.longest_or_shortest(root, start, min, max, false)?,
                    };
                    let Some(end) = end else { break };
                    if self.dissect(root, start, end)? {
                        return Ok(Some((start, end)));
                    }
                    if end == if shorter { max } else { start } {
                        break;
                    }
                    match shorter {
                        true => min = self.after(end),
                        false => max = before(self.on.text, end),
                    }
                }
                start = self.after(start);
            }
            close = self.after(close);
            // Postgres does not look at the end again, and so nor does this.
            if close >= len {
                return Ok(None);
            }
        }
    }

    /// The longest or the shortest match of a node from `start` that ends
    /// from `min` to `max`. A reference to a group that has matched is
    /// compared with it.
    fn longest_or_shortest(
        &mut self,
        node: usize,
        start: usize,
        min: usize,
        max: usize,
        shortest: bool,
    ) -> Result<Option<usize>, Error> {
        // Every way that is tried comes here, whatever is known of it.
        self.on.check()?;
        if let Op::Backref {
            group,
            min: m,
            max: n,
        } = self.on.program.nodes[node].op
            && let Some(span) = self.groups[group]
        {
            return Ok(self.repeats(span, (m, n), start, (min, max), shortest));
        }
        match shortest {
            true => self.on.shortest(node, start, min, max),
            false => self.on.longest(node, start, max),
        }
    }

    fn longest(&mut self, node: usize, start: usize, max: usize) -> Result<Option<usize>, Error> {
        self.longest_or_shortest(node, start, start, max, false)
    }

    /// Whether the node matches all of it.
    fn is_whole(&mut self, node: usize, start: usize, end: usize) -> Matched {
        Ok(self.longest(node, start, end)? == Some(end))
    }

    fn same(&self, a: Span, at: usize) -> bool {
        let text = self.on.text;
        let (a, b) = (&text[a.start..a.end], &text[at..at + a.end - a.start]);
        match self.on.program.icase {
            true => a.eq_ignore_ascii_case(b),
            false => a == b,
        }
    }

    /// Where the repeats of what `span` is end from `start`
    /// (`dfa_backref`).
    fn repeats(
        &self,
        span: Span,
        times: (u16, Option<u16>),
        start: usize,
        (min, max): (usize, usize),
        shortest: bool,
    ) -> Option<usize> {
        let len = span.end - span.start;
        if len == 0 {
            return (min == start).then_some(start);
        }
        let least = min.saturating_sub(start).div_ceil(len);
        let least = least.max(times.0.into());
        let most = (max - start) / len;
        let most = times.1.map_or(most, |n| most.min(n.into()));
        if most < least {
            return None;
        }
        let enough = if shortest { least } else { most };
        let mut n = 0;
        while n < enough && self.same(span, start + n * len) {
            n += 1;
        }
        (n >= least).then_some(start + n * len)
    }
}

#[cfg(test)]
impl Regex {
    /// How many instructions it is.
    pub(crate) fn program_len(&self) -> usize {
        self.program.insts.len()
    }
}
