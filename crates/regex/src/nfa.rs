//! The instructions that match a pattern's parts. The parts lie in each
//! other, and so do their instructions: a part is where it begins and
//! where it ends in the one program there is, so that a program is as long
//! as the pattern however deep its groups are.

use std::collections::BTreeMap;

use memchr::memmem::Finder;

use crate::Error;
use crate::chars::{ClassSet, Classes, Set};
use crate::lang::{Id, Lang, Langs, Look};
use crate::parse::{Node, Op, Parsed};

/// The longest program. It is near where Postgres gives up
/// (`REG_MAX_COMPILE_SPACE`, half a million states).
pub(crate) const LONGEST: usize = 500_000;

#[derive(Clone, Copy, Debug)]
pub(crate) enum Inst {
    /// Steps over a character of the set.
    Char(u32, u32),
    Split(u32, u32),
    Jump(u32),
    /// Goes on where the condition holds.
    Look(u32, u32),
    /// Goes on where the look-around does.
    Around(u32, u32),
}

/// Where a part begins and ends.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Part {
    pub(crate) entry: u32,
    pub(crate) end: u32,
}

/// How to find where a match can begin without an automaton.
#[derive(Debug)]
pub(crate) enum First {
    /// It begins with this text.
    Text(Box<Finder<'static>>),
    /// It begins with one of these bytes.
    One(u8),
    Two(u8, u8),
    Three(u8, u8, u8),
    Any(Box<[bool; 256]>),
}

impl First {
    /// Where the first such place is.
    #[inline]
    pub(crate) fn find(&self, text: &[u8]) -> Option<usize> {
        match *self {
            First::Text(ref f) => f.find(text),
            First::One(a) => memchr::memchr(a, text),
            First::Two(a, b) => memchr::memchr2(a, b, text),
            First::Three(a, b, c) => memchr::memchr3(a, b, c, text),
            First::Any(ref any) => text.iter().position(|b| any[usize::from(*b)]),
        }
    }

    /// Of what begins with one of `bytes`, if looking for them is of use.
    fn of(bytes: Box<[bool; 256]>) -> Option<First> {
        let found: Vec<u8> = (0..=255).filter(|b| bytes[usize::from(*b)]).collect();
        match found[..] {
            [a] => Some(First::One(a)),
            [a, b] => Some(First::Two(a, b)),
            [a, b, c] => Some(First::Three(a, b, c)),
            // Most text would stop it all the time.
            _ if found.len() > 128 => None,
            _ => Some(First::Any(bytes)),
        }
    }
}

/// A look-around's part, which way it looks and what it asks.
#[derive(Debug)]
pub(crate) struct AroundPart {
    pub(crate) part: Part,
    pub(crate) ahead: bool,
    pub(crate) positive: bool,
}

/// A pattern ready to match.
#[derive(Debug)]
pub(crate) struct Program {
    pub(crate) insts: Vec<Inst>,
    pub(crate) classes: Classes,
    /// The classes in each set.
    sets: Vec<ClassSet>,
    looks: Vec<Look>,
    pub(crate) arounds: Vec<AroundPart>,
    /// What the conditions on the character before a place can tell of it:
    /// a kind for each class, and the last for the start of the text.
    kinds: Vec<u16>,
    /// A class of each kind, which the conditions hold for or not as for any
    /// other of it.
    of_kinds: Vec<u16>,
    pub(crate) nodes: Vec<Node>,
    /// Of each node.
    pub(crate) parts: Vec<Part>,
    pub(crate) root: usize,
    pub(crate) groups: usize,
    pub(crate) icase: bool,
    /// Whether it can only match from the start of the text.
    pub(crate) anchored: bool,
    pub(crate) first: Option<First>,
    /// Whether the text to begin with is all of the pattern.
    pub(crate) literal: Option<usize>,
}

struct Emitter<'a> {
    langs: &'a Langs,
    insts: Vec<Inst>,
    /// Which expressions are parts, and where they first are.
    parts: Vec<Option<Part>>,
    wanted: Vec<bool>,
}

impl Emitter<'_> {
    fn push(&mut self, i: Inst) -> u32 {
        self.insts.push(i);
        self.insts.len() as u32 - 1
    }

    /// Where the instructions of `id` begin that go on at `next`; with
    /// `free` its conditions always hold.
    fn emit(&mut self, id: Id, mut next: u32, free: bool) -> u32 {
        let i = id.0 as usize;
        let wanted = !free && self.wanted[i] && self.parts[i].is_none();
        if wanted {
            // Its end is its own.
            next = self.push(Inst::Jump(next));
        }
        let entry = match self.langs.get(id) {
            Lang::Empty => next,
            Lang::Char(set) => self.push(Inst::Char(*set, next)),
            Lang::Cat(ids) => ids.iter().rev().fold(next, |n, i| self.emit(*i, n, free)),
            Lang::Or(ids) => {
                let (last, others) = ids.split_last().expect("a branch");
                let last = self.emit(*last, next, free);
                others.iter().rev().fold(last, |after, i| {
                    let this = self.emit(*i, next, free);
                    self.push(Inst::Split(this, after))
                })
            }
            Lang::Repeat(id, min, max) => {
                let (mut entry, mut fixed) = (next, *min);
                match max {
                    Some(max) => {
                        for _ in *min..*max {
                            let this = self.emit(*id, entry, free);
                            entry = self.push(Inst::Split(this, next));
                        }
                    }
                    None => {
                        let split = self.push(Inst::Jump(next));
                        let this = self.emit(*id, split, free);
                        self.insts[split as usize] = Inst::Split(this, next);
                        // The loop is one of those there must be.
                        entry = if fixed > 0 { this } else { split };
                        fixed = fixed.saturating_sub(1);
                    }
                }
                (0..fixed).fold(entry, |n, _| self.emit(*id, n, free))
            }
            Lang::Look(_) | Lang::Around(_) if free => next,
            Lang::Look(n) => self.push(Inst::Look(*n, next)),
            Lang::Around(n) => self.push(Inst::Around(*n, next)),
            Lang::Free(id) => self.emit(*id, next, true),
        };
        if wanted {
            self.parts[i] = Some(Part { entry, end: next });
        }
        entry
    }

    /// The part `id`, emitted now if it is in no other.
    fn part(&mut self, id: Id) -> Result<Part, Error> {
        let i = id.0 as usize;
        if let Some(p) = self.parts[i] {
            return Ok(p);
        }
        if self.insts.len().saturating_add(self.langs.size(id)) > LONGEST {
            return Err(Error::TooBig);
        }
        self.wanted[i] = true;
        self.emit(id, 0, false);
        self.parts[i].ok_or(Error::TooBig)
    }
}

impl Program {
    pub(crate) fn new(parsed: Parsed, halt: &dyn Fn() -> bool) -> Result<Program, Error> {
        let Parsed { langs, nodes, .. } = parsed;
        let mut wanted = vec![false; langs.len()];
        let mut used = vec![parsed.root];
        while let Some(n) = used.pop() {
            wanted[nodes[n].lang.0 as usize] = true;
            used.extend(&nodes[n].children);
        }
        let mut e = Emitter {
            langs: &langs,
            insts: Vec::new(),
            parts: vec![None; langs.len()],
            wanted,
        };
        let root = e.part(nodes[parsed.root].lang)?;
        let none = root;
        let mut parts = vec![none; nodes.len()];
        let mut used = vec![parsed.root];
        while let Some(n) = used.pop() {
            parts[n] = e.part(nodes[n].lang)?;
            used.extend(&nodes[n].children);
        }
        let mut arounds = Vec::with_capacity(langs.arounds.len());
        for a in &langs.arounds {
            let (part, ahead, positive) = (e.part(a.lang)?, a.ahead, a.positive);
            arounds.push(AroundPart {
                part,
                ahead,
                positive,
            });
        }
        let insts = e.insts;
        let (classes, sets) = Classes::new(&langs.sets, halt)?;
        let mut program = Program {
            insts,
            sets,
            looks: langs.looks,
            arounds,
            kinds: Vec::new(),
            of_kinds: Vec::new(),
            classes,
            nodes,
            parts,
            root: parsed.root,
            groups: parsed.groups,
            icase: parsed.icase,
            anchored: false,
            first: None,
            literal: None,
        };
        program.tell_kinds(halt)?;
        program.find_first(root, &langs.sets);
        Ok(program)
    }

    /// Whether the set holds the class.
    #[inline]
    pub(crate) fn holds(&self, set: u32, class: usize) -> bool {
        let ranges = &self.sets[set as usize];
        let after = ranges.partition_point(|r| usize::from(r.0) <= class);
        after > 0 && class <= usize::from(ranges[after - 1].1)
    }

    /// Whether a condition holds after a character of this kind and before
    /// one of this class, which is `None` at the end of the text.
    pub(crate) fn look(&self, n: u32, kind: u32, next: Option<usize>) -> bool {
        let look = &self.looks[n as usize];
        let behind = || usize::from(self.of_kinds[kind as usize]);
        let class = if look.ahead { next } else { Some(behind()) };
        match class {
            Some(class) if class < self.classes.count => self.holds(look.set, class),
            _ => look.edge,
        }
    }

    /// Whether the instruction asks something of the place it is at.
    pub(crate) fn asks(&self, pc: u32) -> bool {
        matches!(self.insts[pc as usize], Inst::Look(..) | Inst::Around(..))
    }

    fn tell_kinds(&mut self, halt: &dyn Fn() -> bool) -> Result<(), Error> {
        // As the sets split the characters into classes, these split those.
        let edge = self.classes.count as u32;
        let mut kinds = vec![0u32; edge as usize + 1];
        let mut count = 1;
        for look in self.looks.iter().filter(|l| !l.ahead) {
            if halt() {
                return Err(Error::Stopped);
            }
            let set = self.sets[look.set as usize].iter();
            let mut held: Vec<(u32, u32)> = set.map(|r| (r.0.into(), r.1.into())).collect();
            held.extend(look.edge.then_some((edge, edge)));
            let mut held = Set::new(held);
            if held.ranges().iter().map(|r| r.1 - r.0 + 1).sum::<u32>() > edge / 2 {
                held = held.complement();
            }
            let mut split = BTreeMap::new();
            for &(from, to) in held.ranges().iter().filter(|r| r.0 <= edge) {
                for kind in &mut kinds[from as usize..=to.min(edge) as usize] {
                    *kind = *split.entry(*kind).or_insert_with(|| {
                        count += 1;
                        count - 1
                    });
                }
            }
        }
        let mut number = BTreeMap::new();
        for (class, kind) in kinds.iter().enumerate() {
            let next = number.len() as u16;
            let n = *number.entry(*kind).or_insert(next);
            if n == next {
                self.of_kinds.push(class as u16);
            }
            self.kinds.push(n);
        }
        Ok(())
    }

    /// The kind of a class; that of the start of the text is after them.
    #[inline]
    pub(crate) fn kind(&self, class: usize) -> u32 {
        self.kinds[class].into()
    }

    /// How many kinds there are.
    pub(crate) fn kind_count(&self) -> usize {
        self.of_kinds.len()
    }

    /// Whether a part can only match from the start of the text.
    fn at_start(&self, leaves: &[u32]) -> bool {
        let starts = |pc: &u32| match self.insts[*pc as usize] {
            Inst::Look(n, _) => {
                let l = &self.looks[n as usize];
                !l.ahead && l.edge && self.sets[l.set as usize].is_empty()
            }
            _ => false,
        };
        !leaves.is_empty() && leaves.iter().all(starts)
    }

    /// Follows the instructions from `pc` that need nothing, and calls
    /// `leaf` with those that need something, or `end`.
    pub(crate) fn follow(&self, pc: u32, end: u32, seen: &mut Seen, leaves: &mut Vec<u32>) {
        seen.stack.push(pc);
        while let Some(pc) = seen.stack.pop() {
            if !seen.add(pc) {
                continue;
            }
            match self.insts[pc as usize] {
                _ if pc == end => leaves.push(pc),
                Inst::Jump(a) => seen.stack.push(a),
                Inst::Split(a, b) => seen.stack.extend([b, a]),
                _ => leaves.push(pc),
            }
        }
    }

    /// The characters a match can go on with from `pc`, whatever the
    /// conditions on the way say; `None` if it can end. Whether there are
    /// conditions is added to `asked`.
    fn chars_from(&self, pc: u32, end: u32, seen: &mut Seen, asked: &mut bool) -> Vec<(u32, u32)> {
        let (mut chars, mut leaves) = (Vec::new(), Vec::new());
        seen.clear();
        self.follow(pc, end, seen, &mut leaves);
        while let Some(pc) = leaves.pop() {
            match self.insts[pc as usize] {
                _ if pc == end => return Vec::new(),
                Inst::Look(_, next) | Inst::Around(_, next) => {
                    *asked = true;
                    self.follow(next, end, seen, &mut leaves);
                }
                Inst::Char(set, next) => chars.push((set, next)),
                Inst::Jump(_) | Inst::Split(..) => {}
            }
        }
        chars
    }

    /// Finds what a match of `part` begins with.
    fn find_first(&mut self, part: Part, sets: &[Set]) {
        /// A longer start would not be found faster.
        const ENOUGH: usize = 4096;
        let mut seen = Seen::new(self.insts.len());
        let mut leaves = Vec::new();
        self.follow(part.entry, part.end, &mut seen, &mut leaves);
        self.anchored = self.at_start(&leaves);
        let mut asked = false;
        let mut chars = self.chars_from(part.entry, part.end, &mut seen, &mut asked);
        if self.anchored || chars.is_empty() {
            return;
        }
        let mut bytes = Box::new([false; 256]);
        for (set, _) in &chars {
            first_bytes(&sets[*set as usize], &mut bytes);
        }
        let mut text = String::new();
        let mut at = part.entry;
        while let [(set, next)] = chars[..]
            && text.len() < ENOUGH
            && let Some(c) = sets[set as usize].only().and_then(char::from_u32)
        {
            text.push(c);
            at = next;
            chars = self.chars_from(at, part.end, &mut seen, &mut asked);
        }
        seen.clear();
        leaves.clear();
        self.follow(at, part.end, &mut seen, &mut leaves);
        if leaves[..] == [part.end] && !asked {
            self.literal = Some(text.len());
        }
        self.first = match text.len() {
            0 | 1 => First::of(bytes),
            _ => Some(First::Text(Box::new(Finder::new(&text).into_owned()))),
        };
    }

    /// Whether anything is asked of the nodes below the root.
    pub(crate) fn has_tree(&self) -> bool {
        let root = &self.nodes[self.root];
        root.op != Op::Leaf || root.group.is_some()
    }

    /// Bytes on the heap, about.
    pub(crate) fn size(&self) -> usize {
        size_of_val(&self.insts[..])
            + self.classes.size()
            + self
                .sets
                .iter()
                .map(|s| 32 + size_of_val(&s[..]))
                .sum::<usize>()
            + self.looks.len() * size_of::<Look>()
            + 2 * self.of_kinds.len()
            + 2 * self.kinds.len()
            + self.nodes.len() * (size_of::<Node>() + 16 + size_of::<Part>())
            + self.literal.unwrap_or(0)
    }
}

/// Marks the first bytes of the characters in `set`.
fn first_bytes(set: &Set, bytes: &mut [bool; 256]) {
    const LAST: u32 = char::MAX as u32;
    // Later characters begin with the same byte or a later one.
    let first = |c: u32| match c {
        0..=0x7F => c as usize,
        0x80..=0x7FF => 0xC0 | (c >> 6) as usize,
        0x800..=0xFFFF => 0xE0 | (c >> 12) as usize,
        _ => 0xF0 | (c >> 18) as usize,
    };
    for &(from, to) in set.ranges() {
        if from <= LAST {
            bytes[first(from)..=first(to.min(LAST))].fill(true);
        }
    }
    // No character begins with one of these.
    bytes[0x80..0xC0].fill(false);
}

/// The instructions that were come to.
#[derive(Debug, Default)]
pub(crate) struct Seen {
    marks: Vec<u32>,
    now: u32,
    stack: Vec<u32>,
}

impl Seen {
    /// Bytes on the heap.
    pub(crate) fn size(&self) -> usize {
        4 * (self.marks.capacity() + self.stack.capacity())
    }

    pub(crate) fn new(insts: usize) -> Seen {
        Seen {
            marks: vec![0; insts],
            now: 1,
            stack: Vec::new(),
        }
    }

    /// Forgets them all, and makes room for so many.
    pub(crate) fn fit(&mut self, insts: usize) {
        self.marks.resize(insts, 0);
        self.stack.clear();
        self.clear();
    }

    pub(crate) fn clear(&mut self) {
        self.now = self.now.wrapping_add(1);
        if self.now == 0 {
            self.marks.fill(0);
            self.now = 1;
        }
    }

    /// Whether it is new.
    fn add(&mut self, pc: u32) -> bool {
        let mark = &mut self.marks[pc as usize];
        std::mem::replace(mark, self.now) != self.now
    }
}
