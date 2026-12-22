//! The automata that say how far a part of a pattern matches, built as the
//! text is read and kept from one text to the next.
//!
//! A state is the instructions a match may be at between two characters.
//! What they ask of the place between is settled by the step over the
//! character after it, so a step also tells whether a match ended before
//! that character. What a look-around says is of the text and not of the
//! character, so it is asked each time, and a step is kept for each answer.

mod states;

use std::collections::BTreeMap;

use crate::Error;
use crate::nfa::{Inst, Program, Seen};
pub(crate) use states::KEPT;
use states::{ASK, COLD, DEAD, Dfa, MATCH, ROW, UNKNOWN};

/// What building a state needs.
#[derive(Debug, Default)]
struct Scratch {
    seen: Seen,
    /// Where the instructions that ask for something are.
    leaves: Vec<u32>,
    /// Where they go on.
    next: Vec<u32>,
}

impl Scratch {
    fn size(&self) -> usize {
        self.seen.size() + 4 * (self.leaves.capacity() + self.next.capacity())
    }
}

/// The automata of a pattern, as far as they are built.
#[derive(Debug, Default)]
pub(crate) struct Automata {
    /// That of the search, of each node and of each look-around. One is
    /// away while it runs.
    all: Vec<Option<Box<Dfa>>>,
    size: usize,
    scratch: Scratch,
}

impl Automata {
    /// Bytes on the heap, about.
    pub(crate) fn size(&self) -> usize {
        self.size + self.scratch.size() + self.all.len() * size_of::<Option<Box<Dfa>>>()
    }

    /// Keeps no more than a pattern may between searches.
    pub(crate) fn trim(&mut self) {
        if self.size > KEPT {
            self.all.clear();
            self.size = 0;
        }
    }

    /// Forgets how far looks behind have come: the text is another.
    pub(crate) fn new_text(&mut self, program: &Program) {
        if !program.arounds.is_empty() {
            for dfa in self.all.iter_mut().flatten() {
                dfa.behind = None;
            }
        }
    }
}

/// The automaton that searches for the whole pattern.
const SEARCH: usize = 0;

/// The automata of a program on a text.
pub(crate) struct Machine<'a> {
    pub(crate) program: &'a Program,
    pub(crate) text: &'a [u8],
    pub(crate) automata: &'a mut Automata,
    /// Whether to give up.
    pub(crate) halt: &'a dyn Fn() -> bool,
}

type Found = Result<Option<usize>, Error>;

impl Machine<'_> {
    /// Gives up if the caller wants to.
    pub(crate) fn check(&self) -> Result<(), Error> {
        match (self.halt)() {
            true => Err(Error::Stopped),
            false => Ok(()),
        }
    }

    fn stride(&self) -> usize {
        self.program.classes.count + 1
    }

    /// Takes automaton `n` to run it.
    fn take(&mut self, n: usize) -> Box<Dfa> {
        let (p, a) = (self.program, &mut *self.automata);
        if a.size > 4 * KEPT {
            a.all.iter_mut().flatten().for_each(|d| d.clear());
            a.size = a.all.iter().flatten().map(|d| d.size()).sum();
        }
        if n >= a.all.len() {
            a.all.resize_with(n + 1, || None);
        }
        if let Some(d) = a.all[n].take() {
            a.size -= d.size();
            return d;
        }
        let nodes = p.parts.len();
        Box::new(match n.checked_sub(1) {
            None => Dfa::new(p.parts[p.root], !p.anchored),
            Some(n) if n < nodes => Dfa::new(p.parts[n], false),
            Some(n) => {
                let around = &p.arounds[n - nodes];
                Dfa::new(around.part, !around.ahead)
            }
        })
    }

    fn put(&mut self, n: usize, d: Box<Dfa>) {
        self.automata.size += d.size();
        self.automata.all[n] = Some(d);
    }

    /// The class of the character at `at`, which is of the end if there is
    /// none, and its width.
    #[inline]
    fn class(&self, at: usize) -> (usize, usize) {
        match at < self.text.len() {
            true => self.program.classes.at(self.text, at),
            false => (self.program.classes.count, 0),
        }
    }

    /// The state a match is in that begins at `at`.
    fn start(&mut self, d: &mut Dfa, at: usize) -> u32 {
        let kind = match at {
            _ if self.program.kind_count() == 1 => 0,
            0 => self.program.kind(self.program.classes.count),
            _ => {
                let before = crate::chars::before(self.text, at);
                self.program.kind(self.class(before).0)
            }
        };
        match d.starts.get(kind as usize) {
            Some(&row) if row != UNKNOWN => row,
            _ => self.new_start(d, kind),
        }
    }

    #[cold]
    fn new_start(&mut self, d: &mut Dfa, kind: u32) -> u32 {
        let mut s = self.scratch();
        self.program
            .follow(d.part.entry, d.part.end, &mut s.seen, &mut s.leaves);
        let row = self.state(d, &mut s, kind);
        if d.starts.len() <= kind as usize {
            d.starts.resize(kind as usize + 1, UNKNOWN);
        }
        d.starts[kind as usize] = row;
        self.automata.scratch = s;
        row
    }

    fn scratch(&mut self) -> Scratch {
        let mut s = std::mem::take(&mut self.automata.scratch);
        s.seen.fit(self.program.insts.len());
        s.leaves.clear();
        s.next.clear();
        s
    }

    /// The row of the state with the leaves in `s` after `kind`.
    fn state(&self, d: &mut Dfa, s: &mut Scratch, kind: u32) -> u32 {
        s.leaves.sort_unstable();
        let asks = |pc: &u32| *pc != d.part.end && self.program.asks(*pc);
        let kind = if s.leaves.iter().any(asks) { kind } else { 0 };
        if d.size() + 4 * (self.stride() + s.leaves.len()) > KEPT {
            d.clear();
        }
        d.intern(&s.leaves, kind, self.stride())
    }

    /// The step from the state at `row` over the character at `at`, which
    /// is of `class`; what is kept of it is not all that it is.
    #[cold]
    fn step(&mut self, d: &mut Dfa, row: u32, at: usize, class: usize) -> Result<u32, Error> {
        let mut step = d.steps[row as usize + class];
        while step & ASK != 0 {
            let ask = d.asks[(step & ROW) as usize];
            step = ask.then[usize::from(self.around(ask.around as usize, at)?)];
        }
        match step {
            UNKNOWN => self.new_step(d, row, at, class),
            step => Ok(step),
        }
    }

    fn new_step(&mut self, d: &mut Dfa, row: u32, at: usize, class: usize) -> Result<u32, Error> {
        self.check()?;
        let program = self.program;
        let next = Some(class).filter(|c| *c < program.classes.count);
        // The look-arounds on the way, and what they said. Each round asks
        // those that what is known leads to, until all are known; none is
        // asked while there is a scratch in use, for it may need it.
        let (mut asked, mut said) = (Vec::new(), BTreeMap::new());
        let (mut s, mut step) = loop {
            let mut s = self.scratch();
            let known = asked.len();
            let step = self.settle(d, row, next, &mut s, &mut asked, &said);
            if asked.len() == known {
                break (s, step);
            }
            self.automata.scratch = s;
            for (n, holds) in &mut asked[known..] {
                *holds = self.around(*n as usize, at)?;
                said.insert(*n, *holds);
            }
        };
        let cleared = d.cleared;
        s.seen.clear();
        for on in &s.next {
            program.follow(*on, d.part.end, &mut s.seen, &mut s.leaves);
        }
        let cold = s.leaves.is_empty();
        if let Some(class) = next.filter(|_| !cold || d.restarts) {
            if d.restarts {
                program.follow(d.part.entry, d.part.end, &mut s.seen, &mut s.leaves);
            }
            step |= self.state(d, &mut s, program.kind(class));
            if cold {
                step |= COLD;
            }
        } else {
            step |= DEAD;
        }
        // The state it is from may have been forgotten.
        if d.cleared == cleared {
            d.keep(row as usize + class, &asked, step);
        }
        self.automata.scratch = s;
        Ok(step)
    }

    /// Follows the conditions of the state at `row` that hold before
    /// `next`, and puts where the characters lead in `s.next`; whether a
    /// match has ended. Look-arounds that have not `said` are added to
    /// `asked`, and not followed.
    fn settle(
        &self,
        d: &Dfa,
        row: u32,
        next: Option<usize>,
        s: &mut Scratch,
        asked: &mut Vec<(u32, bool)>,
        said: &BTreeMap<u32, bool>,
    ) -> u32 {
        let program = self.program;
        let state = d.states[row as usize / self.stride()];
        s.leaves
            .extend_from_slice(&d.insts[state.from as usize..state.to as usize]);
        let mut step = 0;
        while let Some(pc) = s.leaves.pop() {
            let on = match program.insts[pc as usize] {
                _ if pc == d.part.end => {
                    step = MATCH;
                    None
                }
                Inst::Char(set, on) => {
                    if next.is_some_and(|c| program.holds(set, c)) {
                        s.next.push(on);
                    }
                    None
                }
                Inst::Look(n, on) => program.look(n, state.kind, next).then_some(on),
                Inst::Around(n, on) => {
                    let holds = said.get(&n);
                    if holds.is_none() {
                        asked.push((n, false));
                    }
                    holds.is_some_and(|h| *h).then_some(on)
                }
                Inst::Jump(_) | Inst::Split(..) => None,
            };
            if let Some(on) = on {
                program.follow(on, d.part.end, &mut s.seen, &mut s.leaves);
            }
        }
        step
    }

    /// Whether look-around `n` holds at `at`.
    fn around(&mut self, n: usize, at: usize) -> Result<bool, Error> {
        self.check()?;
        let around = &self.program.arounds[n];
        let id = 1 + self.program.parts.len() + n;
        let mut d = self.take(id);
        let found = match around.ahead {
            true => {
                let end = self.text.len();
                self.run_shortest(&mut d, at, at, end).map(|e| e.is_some())
            }
            false => self.run_behind(&mut d, at),
        };
        self.put(id, d);
        Ok(found? == around.positive)
    }

    /// Where the longest match of a node from `start` ends that ends at
    /// `stop` or before it.
    pub(crate) fn longest(&mut self, node: usize, start: usize, stop: usize) -> Found {
        let mut d = self.take(1 + node);
        let found = self.run_longest(&mut d, start, stop);
        self.put(1 + node, d);
        found
    }

    /// Where the shortest one ends that ends at `min` or after it, and at
    /// `max` or before it.
    pub(crate) fn shortest(&mut self, node: usize, start: usize, min: usize, max: usize) -> Found {
        let mut d = self.take(1 + node);
        let found = self.run_shortest(&mut d, start, min, max);
        self.put(1 + node, d);
        found
    }

    fn run_longest(&mut self, d: &mut Dfa, start: usize, stop: usize) -> Found {
        let mut row = self.start(d, start);
        let (mut at, mut last) = (start, None);
        let ascii = &self.program.classes.ascii;
        let quick = &self.text[..self.text.len().min(stop + 1)];
        loop {
            while let Some(&b) = quick.get(at)
                && b < 128
            {
                let step = d.steps[row as usize + usize::from(ascii[usize::from(b)])];
                if step & (UNKNOWN | DEAD | ASK) != 0 {
                    break;
                }
                if step & MATCH != 0 {
                    last = Some(at);
                }
                row = step & ROW;
                at += 1;
            }
            if at > stop {
                return Ok(last);
            }
            let (class, width) = self.class(at);
            let mut step = d.steps[row as usize + class];
            if step & (UNKNOWN | ASK) != 0 {
                step = self.step(d, row, at, class)?;
            }
            if step & MATCH != 0 {
                last = Some(at);
            }
            if step & DEAD != 0 {
                return Ok(last);
            }
            row = step & ROW;
            at += width;
        }
    }

    fn run_shortest(&mut self, d: &mut Dfa, start: usize, min: usize, max: usize) -> Found {
        let mut row = self.start(d, start);
        let mut at = start;
        while at <= max {
            let (class, width) = self.class(at);
            let mut step = d.steps[row as usize + class];
            if step & (UNKNOWN | ASK) != 0 {
                step = self.step(d, row, at, class)?;
            }
            if step & MATCH != 0 && at >= min {
                return Ok(Some(at));
            }
            if step & DEAD != 0 {
                break;
            }
            row = step & ROW;
            at += width;
        }
        Ok(None)
    }

    /// Whether a match that began anywhere ends at `at`.
    fn run_behind(&mut self, d: &mut Dfa, at: usize) -> Result<bool, Error> {
        let (mut now, mut row) = match d.behind {
            Some(b) if b.0 <= at => b,
            _ => (0, self.start(d, 0)),
        };
        loop {
            let (class, width) = self.class(now);
            let mut step = d.steps[row as usize + class];
            if step & (UNKNOWN | ASK) != 0 {
                step = self.step(d, row, now, class)?;
            }
            if now == at {
                return Ok(step & MATCH != 0);
            }
            row = step & ROW;
            now += width;
            d.behind = Some((now, row));
        }
    }

    /// Where the first match that begins at `from` or later ends, if the
    /// shortest is taken, and a place it does not begin before.
    pub(crate) fn search(&mut self, from: usize) -> Result<Option<(usize, usize)>, Error> {
        let mut d = self.take(SEARCH);
        let found = self.run_search(&mut d, from);
        self.put(SEARCH, d);
        found
    }

    fn run_search(&mut self, d: &mut Dfa, from: usize) -> Result<Option<(usize, usize)>, Error> {
        let (program, text) = (self.program, self.text);
        let ascii = &program.classes.ascii;
        let mut row = self.start(d, from);
        let (mut at, mut cold, mut is_cold) = (from, from, true);
        loop {
            if is_cold && let Some(first) = &program.first {
                let Some(skip) = first.find(&text[at..]) else {
                    return Ok(None);
                };
                if skip > 0 {
                    at += skip;
                    cold = at;
                    row = self.start(d, at);
                }
            }
            while let Some(&b) = text.get(at)
                && b < 128
            {
                let step = d.steps[row as usize + usize::from(ascii[usize::from(b)])];
                if step >= ASK {
                    if step & !ROW != COLD || program.first.is_some() {
                        break;
                    }
                    cold = at + 1;
                }
                row = step & ROW;
                at += 1;
            }
            let (class, width) = self.class(at);
            let mut step = d.steps[row as usize + class];
            if step & (UNKNOWN | ASK) != 0 {
                step = self.step(d, row, at, class)?;
            }
            if step & MATCH != 0 {
                return Ok(Some((cold, at)));
            }
            if step & DEAD != 0 {
                return Ok(None);
            }
            row = step & ROW;
            at += width;
            is_cold = step & COLD != 0;
            if is_cold {
                cold = at;
            }
        }
    }
}
