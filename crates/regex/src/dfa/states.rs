//! The states of one automaton, and the steps between them.

use crate::nfa::Part;

/// A match ended before the character that was stepped over.
pub(super) const MATCH: u32 = 1 << 31;
/// After it only a match that begins there can be.
pub(super) const COLD: u32 = 1 << 30;
/// After it nothing can match.
pub(super) const DEAD: u32 = 1 << 29;
/// The step was not taken yet.
pub(super) const UNKNOWN: u32 = 1 << 28;
/// What the step is depends on a look-around; the rest says which.
pub(super) const ASK: u32 = 1 << 27;
/// Where the row of the next state is, without the rest.
pub(super) const ROW: u32 = ASK - 1;

/// How many bytes of states one automaton keeps, and all of them do between
/// searches. The crate's own tests keep few, to forget them often.
pub(crate) const KEPT: usize = if cfg!(test) { 2 << 10 } else { 256 << 10 };

/// The instructions of a state, and the kind of the character before it if
/// they ask for one.
#[derive(Clone, Copy, Debug)]
pub(super) struct State {
    pub(super) from: u32,
    pub(super) to: u32,
    pub(super) kind: u32,
}

/// A step that depends on a look-around: which, and what it is if that does
/// not hold and if it does.
#[derive(Clone, Copy, Debug)]
pub(super) struct Ask {
    pub(super) around: u32,
    pub(super) then: [u32; 2],
}

/// One automaton.
#[derive(Debug)]
pub(crate) struct Dfa {
    pub(super) part: Part,
    /// Whether a match may also begin at each place that is come to.
    pub(super) restarts: bool,
    /// The steps from each state over each class, and over the end.
    pub(super) steps: Vec<u32>,
    pub(super) asks: Vec<Ask>,
    pub(super) states: Vec<State>,
    pub(super) insts: Vec<u32>,
    /// The states by a hash of what they are; zero is none.
    table: Vec<u32>,
    /// The first state after each kind of character.
    pub(super) starts: Vec<u32>,
    /// Where a look behind has come to.
    pub(super) behind: Option<(usize, u32)>,
    /// How often its states were forgotten.
    pub(super) cleared: u32,
}

impl Dfa {
    pub(super) fn new(part: Part, restarts: bool) -> Dfa {
        Dfa {
            part,
            restarts,
            steps: Vec::new(),
            asks: Vec::new(),
            states: Vec::new(),
            insts: Vec::new(),
            table: Vec::new(),
            starts: Vec::new(),
            behind: None,
            cleared: 0,
        }
    }

    /// Forgets all states but the one a look behind has come to: without it
    /// the look would start over from where the text does.
    pub(super) fn clear(&mut self) {
        let mut fresh = Dfa::new(self.part, self.restarts);
        fresh.cleared = self.cleared.wrapping_add(1);
        if let Some((at, row)) = self.behind {
            let stride = self.steps.len() / self.states.len();
            let State { from, to, kind } = self.states[row as usize / stride];
            let insts = &self.insts[from as usize..to as usize];
            fresh.behind = Some((at, fresh.intern(insts, kind, stride)));
        }
        *self = fresh;
    }

    pub(super) fn size(&self) -> usize {
        size_of_val(&self.states[..])
            + size_of_val(&self.asks[..])
            + 4 * (self.steps.len() + self.insts.len() + self.table.len() + self.starts.len())
    }

    /// The row of the state that is `insts` after `kind`.
    pub(super) fn intern(&mut self, insts: &[u32], kind: u32, stride: usize) -> u32 {
        if 2 * self.states.len() >= self.table.len() {
            self.grow();
        }
        let mask = self.table.len() - 1;
        let mut slot = hash(insts, kind) as usize & mask;
        while self.table[slot] != 0 {
            let n = self.table[slot] as usize - 1;
            let s = self.states[n];
            if s.kind == kind && self.insts[s.from as usize..s.to as usize] == *insts {
                return (n * stride) as u32;
            }
            slot = (slot + 1) & mask;
        }
        let from = self.insts.len() as u32;
        self.insts.extend_from_slice(insts);
        let to = self.insts.len() as u32;
        self.states.push(State { from, to, kind });
        self.table[slot] = self.states.len() as u32;
        let row = self.steps.len();
        self.steps.resize(row + stride, UNKNOWN);
        row as u32
    }

    /// Keeps the step at `slot`, which depended on these look-arounds.
    pub(super) fn keep(&mut self, slot: usize, asked: &[(u32, bool)], step: u32) {
        let mut before = None;
        for &(around, holds) in asked {
            let next = self.asks.len();
            let slot = self.slot(slot, before);
            if *slot == UNKNOWN {
                *slot = ASK | next as u32;
            }
            let n = (*slot & ROW) as usize;
            if n == next {
                let then = [UNKNOWN; 2];
                self.asks.push(Ask { around, then });
            }
            before = Some((n, holds));
        }
        *self.slot(slot, before) = step;
    }

    /// The step at `slot`, or what it is after a look-around has answered.
    fn slot(&mut self, slot: usize, asked: Option<(usize, bool)>) -> &mut u32 {
        match asked {
            None => &mut self.steps[slot],
            Some((n, holds)) => &mut self.asks[n].then[usize::from(holds)],
        }
    }

    fn grow(&mut self) {
        let len = (2 * self.table.len()).max(16);
        self.table = vec![0; len];
        for (n, s) in self.states.iter().enumerate() {
            let insts = &self.insts[s.from as usize..s.to as usize];
            let mut slot = hash(insts, s.kind) as usize & (len - 1);
            while self.table[slot] != 0 {
                slot = (slot + 1) & (len - 1);
            }
            self.table[slot] = n as u32 + 1;
        }
    }
}

fn hash(insts: &[u32], kind: u32) -> u64 {
    const BY: u64 = 0x9E37_79B9_7F4A_7C15;
    let mix = |h: u64, i: &u32| (h.rotate_left(5) ^ u64::from(*i)).wrapping_mul(BY);
    let h = insts.iter().fold(u64::from(kind), mix);
    h ^ (h >> 32)
}
