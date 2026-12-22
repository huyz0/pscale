//! What parts of a pattern match, as a graph of expressions: a part that
//! is repeated, or referred to, is in it once.

use std::collections::BTreeMap;

use crate::chars::Set;

/// An expression, by its place in [`Langs`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Id(pub(crate) u32);

/// A condition on the place between two characters.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Look {
    /// Whether it is of the character after, or of the one before.
    pub(crate) ahead: bool,
    /// The set that character must be in.
    pub(crate) set: u32,
    /// Whether it holds where the text begins or ends.
    pub(crate) edge: bool,
}

/// An expression.
#[derive(Debug)]
pub(crate) enum Lang {
    /// The empty string.
    Empty,
    /// One character of a set.
    Char(u32),
    Cat(Vec<Id>),
    Or(Vec<Id>),
    Repeat(Id, u16, Option<u16>),
    /// The empty string, where a condition holds.
    Look(u32),
    /// The same where a look-around of a whole expression does.
    Around(u32),
    /// Another without its conditions.
    Free(Id),
}

/// A look-around.
#[derive(Debug)]
pub(crate) struct Around {
    pub(crate) lang: Id,
    pub(crate) ahead: bool,
    pub(crate) positive: bool,
}

/// The expressions of a pattern.
#[derive(Debug, Default)]
pub(crate) struct Langs {
    langs: Vec<Lang>,
    /// How many instructions each is.
    sizes: Vec<usize>,
    pub(crate) sets: Vec<Set>,
    numbers: BTreeMap<Set, u32>,
    pub(crate) looks: Vec<Look>,
    look_numbers: BTreeMap<Look, u32>,
    pub(crate) arounds: Vec<Around>,
}

impl Langs {
    pub(crate) fn get(&self, id: Id) -> &Lang {
        &self.langs[id.0 as usize]
    }

    pub(crate) fn len(&self) -> usize {
        self.langs.len()
    }

    /// How many instructions `id` is at most.
    pub(crate) fn size(&self, id: Id) -> usize {
        self.sizes[id.0 as usize]
    }

    pub(crate) fn add(&mut self, lang: Lang) -> Id {
        let sum = |ids: &[Id]| {
            let sizes = ids.iter().map(|i| self.size(*i));
            sizes.fold(1usize, usize::saturating_add)
        };
        let size = match &lang {
            Lang::Empty | Lang::Char(_) | Lang::Look(_) | Lang::Around(_) => 1,
            Lang::Cat(ids) => sum(ids),
            Lang::Or(ids) => sum(ids).saturating_add(ids.len()),
            Lang::Free(id) => self.size(*id),
            Lang::Repeat(id, min, max) => {
                let times = usize::from(max.unwrap_or(*min).max(1));
                self.size(*id).saturating_add(2).saturating_mul(times)
            }
        };
        self.langs.push(lang);
        // One more for the mark of its end.
        self.sizes.push(size.saturating_add(1));
        Id(self.langs.len() as u32 - 1)
    }

    /// The number of a set.
    pub(crate) fn set(&mut self, set: Set) -> u32 {
        if let Some(n) = self.numbers.get(&set) {
            return *n;
        }
        let n = self.sets.len() as u32;
        self.sets.push(set.clone());
        self.numbers.insert(set, n);
        n
    }

    pub(crate) fn char(&mut self, set: Set) -> Id {
        let set = self.set(set);
        self.add(Lang::Char(set))
    }

    /// The conditions one after another.
    pub(crate) fn all(&mut self, looks: &[(bool, Set, bool)]) -> Id {
        let ids = looks
            .iter()
            .map(|(ahead, set, edge)| {
                let (ahead, edge) = (*ahead, *edge);
                let set = self.set(set.clone());
                let look = Look { ahead, set, edge };
                let next = self.looks.len() as u32;
                let n = *self.look_numbers.entry(look).or_insert(next);
                if n == next {
                    self.looks.push(look);
                }
                self.add(Lang::Look(n))
            })
            .collect();
        self.cat(ids)
    }

    pub(crate) fn cat(&mut self, mut ids: Vec<Id>) -> Id {
        match ids.len() {
            0 => self.add(Lang::Empty),
            1 => ids.remove(0),
            _ => self.add(Lang::Cat(ids)),
        }
    }

    /// The set of an expression that is one character.
    pub(crate) fn one_char(&self, id: Id) -> Option<&Set> {
        match self.get(id) {
            Lang::Char(set) => Some(&self.sets[*set as usize]),
            _ => None,
        }
    }
}
