//! What a pattern's parts match, and the tree of those that decide where
//! its groups match: a port of the parser in Postgres's `regcomp.c`.
//!
//! Most of a pattern needs no tree: an automaton says how far it matches.
//! A part is a node of its own if it has a group or a back reference
//! in it, or if it prefers short matches where what surrounds it prefers
//! long ones.

mod brackets;
mod tree;

use crate::chars::{Named, Set, other_case};
use crate::lang::{Around, Id, Lang, Langs};
use crate::lex::{Lexer, Token};
use crate::{Error, Flags};
pub(crate) use tree::{BACKR, Node, Op, SHORTER};
use tree::{BRUSE, CAP, LONGER, MIXED, combine, messy, preference, up};

/// How deep groups may be in groups, and how many parts with groups may
/// follow each other: the parser and the search call themselves for each.
pub(crate) const DEEPEST: usize = 500;

/// The most a bound may count to (`DUPMAX`).
const DUPMAX: u32 = 255;

/// A pattern taken apart.
#[derive(Debug)]
pub(crate) struct Parsed {
    pub(crate) langs: Langs,
    pub(crate) nodes: Vec<Node>,
    pub(crate) root: usize,
    pub(crate) groups: usize,
    pub(crate) icase: bool,
}

type Parse<T> = Result<T, Error>;

struct Parser<'a> {
    lex: Lexer<'a>,
    langs: Langs,
    nodes: Vec<Node>,
    /// The node of each group that has ended.
    groups: Vec<Option<usize>>,
    depth: usize,
}

/// What ends the expression that is parsed.
#[derive(Clone, Copy, PartialEq)]
struct Place {
    /// The token after it.
    stop: Token,
    /// In a look-around no group is one.
    look: bool,
}

pub(crate) fn parse(pattern: &[u32], flags: Flags) -> Parse<Parsed> {
    let quoted = flags.has(Flags::QUOTE);
    if quoted && flags.any(Flags::ADVANCED | Flags::EXPANDED | Flags::NEWLINE) {
        return Err(Error::Argument);
    }
    if flags.has(Flags::ADVF) && !flags.has(Flags::EXTENDED) {
        return Err(Error::Argument);
    }
    let mut p = Parser {
        lex: Lexer::new(pattern, flags)?,
        langs: Langs::default(),
        nodes: Vec::new(),
        groups: vec![None],
        depth: 0,
    };
    let root = p.expression(Place {
        stop: Token::End,
        look: false,
    })?;
    if flags.has(Flags::NOSUB) {
        p.forget_groups(root);
    }
    Ok(Parsed {
        langs: p.langs,
        nodes: p.nodes,
        root,
        groups: p.groups.len() - 1,
        icase: p.lex.flags.has(Flags::ICASE),
    })
}

impl Parser<'_> {
    fn sees(&self, t: Token) -> bool {
        self.lex.next == t
    }

    /// Steps over `t` if it is next.
    fn eat(&mut self, t: Token) -> Parse<bool> {
        let found = self.sees(t);
        if found {
            self.lex.advance()?;
        }
        Ok(found)
    }

    fn node(&mut self, op: Op, flags: u8, children: Vec<usize>, lang: Id) -> usize {
        self.nodes.push(Node {
            op,
            flags,
            group: None,
            children,
            lang,
        });
        self.nodes.len() - 1
    }

    fn leaf(&mut self, flags: u8, lang: Id) -> usize {
        self.node(Op::Leaf, flags, Vec::new(), lang)
    }

    /// The node of one child after the other.
    fn pair(&mut self, flags: u8, first: usize, then: usize) -> usize {
        let ids = vec![self.nodes[first].lang, self.nodes[then].lang];
        let lang = self.langs.cat(ids);
        self.node(Op::Cat, flags, vec![first, then], lang)
    }

    fn deeper(&mut self) -> Parse<()> {
        self.depth += 1;
        if self.depth > DEEPEST {
            return Err(Error::TooBig);
        }
        Ok(())
    }

    /// Branches between `|`.
    fn expression(&mut self, at: Place) -> Parse<usize> {
        self.deeper()?;
        let mut flags = LONGER;
        let mut branches = Vec::new();
        loop {
            let b = self.branch(at)?;
            flags |= up(flags | self.nodes[b].flags);
            branches.push(b);
            if !self.eat(Token::Or)? {
                break;
            }
        }
        if !self.sees(at.stop) {
            return Err(Error::Paren);
        }
        self.depth -= 1;
        if let [only] = branches[..] {
            return Ok(only);
        }
        let langs: Vec<Id> = branches.iter().map(|b| self.nodes[*b].lang).collect();
        let chars: Option<Vec<&Set>> = langs.iter().map(|l| self.langs.one_char(*l)).collect();
        let lang = match chars.filter(|_| !messy(flags)) {
            // One character of any of them.
            Some(sets) => {
                let ranges = sets.iter().flat_map(|s| s.ranges()).copied();
                self.langs.char(Set::new(ranges.collect()))
            }
            None => self.langs.add(Lang::Or(langs)),
        };
        Ok(if messy(flags) {
            self.node(Op::Or, flags, branches, lang)
        } else {
            self.leaf(flags, lang)
        })
    }

    fn ended(&self, at: Place) -> bool {
        self.sees(Token::Or) || self.sees(at.stop) || self.sees(Token::End)
    }

    /// One branch, or the rest of one.
    fn branch(&mut self, at: Place) -> Parse<usize> {
        // What needs no node is one, as far as it goes.
        let (mut flags, mut before) = (0, Vec::new());
        while !self.ended(at) {
            if let Some(id) = self.condition()? {
                before.push(id);
                continue;
            }
            if let Some(node) = self.atom(at, &mut flags, &mut before)? {
                return Ok(node);
            }
        }
        let lang = self.langs.cat(before);
        Ok(self.leaf(flags, lang))
    }

    /// A condition on a place, if one is next.
    fn condition(&mut self) -> Parse<Option<Id>> {
        const AHEAD: bool = true;
        const BEHIND: bool = false;
        let line = match self.lex.flags.has(Flags::NLANCH) {
            true => Set::one('\n'.into()),
            false => Set::default(),
        };
        let word = || Set::new(Named::Word.ranges(false).to_vec());
        let other = || word().complement();
        let id = match self.lex.next {
            Token::LineStart => self.langs.all(&[(BEHIND, line, true)]),
            Token::LineEnd => self.langs.all(&[(AHEAD, line, true)]),
            Token::TextStart => self.langs.all(&[(BEHIND, Set::default(), true)]),
            Token::TextEnd => self.langs.all(&[(AHEAD, Set::default(), true)]),
            Token::WordStart => self
                .langs
                .all(&[(BEHIND, other(), true), (AHEAD, word(), false)]),
            Token::WordEnd => self
                .langs
                .all(&[(BEHIND, word(), false), (AHEAD, other(), true)]),
            Token::WordEdge | Token::NotWordEdge => {
                let edge = self.sees(Token::WordEdge);
                let [a, b] = [true, false].map(|starts| {
                    // Whether a word is on each side.
                    let side = |ahead, is| match is {
                        true => (ahead, word(), false),
                        false => (ahead, other(), true),
                    };
                    self.langs
                        .all(&[side(BEHIND, !starts), side(AHEAD, starts == edge)])
                });
                self.langs.add(Lang::Or(vec![a, b]))
            }
            Token::Look { ahead, positive } => {
                self.lex.advance()?;
                let inner = self.expression(Place {
                    stop: Token::Close,
                    look: true,
                })?;
                self.around(self.nodes[inner].lang, ahead, positive)
            }
            _ => return Ok(None),
        };
        self.lex.advance()?;
        Ok(Some(id))
    }

    fn around(&mut self, lang: Id, ahead: bool, positive: bool) -> Id {
        // One of a single character asks for its neighbour only.
        if let Some(set) = self.langs.one_char(lang) {
            let set = match positive {
                true => set.clone(),
                false => set.complement(),
            };
            return self.langs.all(&[(ahead, set, !positive)]);
        }
        self.langs.arounds.push(Around {
            lang,
            ahead,
            positive,
        });
        let n = self.langs.arounds.len() as u32 - 1;
        self.langs.add(Lang::Around(n))
    }

    /// A character, a set or a group, and how often it is repeated. If it
    /// needs a node, the whole branch's is made: what was before it, it,
    /// and the rest, which is parsed too. Otherwise it is added to
    /// `before`, whose flags are `flags`.
    fn atom(&mut self, at: Place, flags: &mut u8, before: &mut Vec<Id>) -> Parse<Option<usize>> {
        let icase = self.lex.flags.has(Flags::ICASE);
        let (mut atom, mut group, mut backref) = (None, false, false);
        let lang = match self.lex.next {
            Token::Close => {
                if self.lex.flags.any(Flags::ADVF) || !self.lex.flags.has(Flags::EXTENDED) {
                    return Err(Error::Paren);
                }
                // POSIX lets an extended expression have one alone.
                self.langs.char(Set::one(')'.into()))
            }
            Token::Plain(c) => {
                let other = other_case(c).filter(|_| icase);
                let mut both = vec![(c, c)];
                both.extend(other.map(|c| (c, c)));
                self.langs.char(Set::new(both))
            }
            Token::Bracket { negated } => {
                let set = self.brackets(negated)?;
                self.langs.char(set)
            }
            Token::In(class) => self.langs.char(Set::new(class.ranges(icase).to_vec())),
            Token::NotIn(class) => {
                let set = Set::new(class.ranges(icase).to_vec());
                self.langs.char(set.complement())
            }
            Token::Any => {
                let set = match self.lex.flags.has(Flags::NLSTOP) {
                    true => Set::one('\n'.into()).complement(),
                    false => Set::all(),
                };
                self.langs.char(set)
            }
            Token::Open { capture } => {
                group = capture && !at.look;
                let n = self.groups.len();
                if group {
                    self.groups.push(None);
                    self.lex.groups = n;
                }
                self.lex.advance()?;
                let mut inner = self.expression(Place {
                    stop: Token::Close,
                    look: at.look,
                })?;
                if group {
                    // `((x))` is two groups of one part.
                    let (lang, inside) = (self.nodes[inner].lang, self.nodes[inner].flags);
                    if self.nodes[inner].group.is_some() {
                        inner = self.node(Op::Group, inside | CAP, vec![inner], lang);
                    }
                    self.nodes[inner].flags |= CAP;
                    self.nodes[inner].group = Some(n);
                    self.groups[n] = Some(inner);
                }
                atom = Some(inner);
                self.nodes[inner].lang
            }
            Token::Backref(n) => {
                let n = n as usize;
                let target = self.groups.get(n).copied().flatten();
                let Some(target) = target.filter(|_| !at.look) else {
                    return Err(Error::Backref);
                };
                self.nodes[target].flags |= BRUSE;
                let lang = self.langs.add(Lang::Free(self.nodes[target].lang));
                let op = Op::Backref {
                    group: n,
                    min: 1,
                    max: Some(1),
                };
                atom = Some(self.node(op, BACKR, Vec::new(), lang));
                backref = true;
                lang
            }
            _ => return Err(Error::Repeat),
        };
        self.lex.advance()?;
        let (min, max, prefers) = self.quantifier()?;
        if max == Some(0) {
            // It is gone, though a back reference to a group in it is legal.
            before.push(self.langs.add(Lang::Empty));
            return Ok(None);
        }
        let once = (min, max) == (1, Some(1));
        let inside = atom.map_or(0, |a: usize| self.nodes[a].flags);
        let f = *flags | prefers | inside;
        if !group && !messy(up(f)) {
            before.push(match once {
                true => lang,
                false => self.langs.add(Lang::Repeat(lang, min, max)),
            });
            *flags = f;
            return Ok(None);
        }
        let atom = atom.unwrap_or_else(|| self.leaf(0, lang));
        let t_flags = combine(prefers, inside);
        let atom = match backref {
            true => self.repeated_backref(atom, min, max, prefers),
            false => self.repeated(atom, min, max, prefers),
        };
        self.with_rest(at, *flags, before, atom, t_flags).map(Some)
    }

    /// The node of `atom` repeated.
    fn repeated(&mut self, atom: usize, min: u16, max: Option<u16>, prefers: u8) -> usize {
        let Node { flags, lang, .. } = self.nodes[atom];
        let f = combine(prefers, flags);
        let own = flags & (LONGER | SHORTER | MIXED);
        let once = (min, max) == (1, Some(1));
        if once && (prefers == 0 || own == 0 || prefers == own) {
            atom
        } else if flags & (CAP | BACKR) == 0 {
            // Where each of them matched does not matter.
            let lang = self.langs.add(Lang::Repeat(lang, min, max));
            self.leaf(f, lang)
        } else if min > 0 && flags & BACKR == 0 {
            // Only the last one's groups count: `x{m,n}` is `x{m-1,n-1}x`.
            let all = Lang::Repeat(lang, min - 1, max.map(|m| m - 1));
            let all = self.langs.add(all);
            let but_last = self.leaf(preference(f), all);
            self.pair(f, but_last, atom)
        } else {
            let lang = self.langs.add(Lang::Repeat(lang, min, max));
            self.node(Op::Repeat { min, max }, f, vec![atom], lang)
        }
    }

    /// The node of a back reference repeated: it counts itself.
    fn repeated_backref(&mut self, atom: usize, min: u16, max: Option<u16>, prefers: u8) -> usize {
        if (min, max) != (1, Some(1)) {
            let lang = self.nodes[atom].lang;
            self.nodes[atom].lang = self.langs.add(Lang::Repeat(lang, min, max));
        }
        let node = &mut self.nodes[atom];
        if let Op::Backref { min: m, max: n, .. } = &mut node.op {
            (*m, *n) = (min, max);
        }
        node.flags |= combine(prefers, node.flags);
        atom
    }

    /// The node of a branch: `before`, `atom` and what is left to parse.
    fn with_rest(
        &mut self,
        at: Place,
        flags: u8,
        before: &mut Vec<Id>,
        atom: usize,
        mut t_flags: u8,
    ) -> Parse<usize> {
        let mut top = flags;
        let first = before.is_empty();
        let start = self.langs.cat(std::mem::take(before));
        let start = self.leaf(flags, start);
        if self.ended(at) {
            if first {
                return Ok(atom);
            }
            top |= combine(top, self.nodes[atom].flags);
            return Ok(self.pair(top, start, atom));
        }
        self.deeper()?;
        let rest = self.branch(at)?;
        self.depth -= 1;
        t_flags |= combine(t_flags, self.nodes[rest].flags);
        top |= combine(top, t_flags);
        if first {
            return Ok(self.pair(top, atom, rest));
        }
        let mut then = self.pair(t_flags, atom, rest);
        let [a, r] = [atom, rest].map(|n| (self.nodes[n].op, self.nodes[n].flags));
        if a.0 == Op::Leaf && r.0 == Op::Leaf && !messy(up(a.1 | r.1)) {
            then = self.leaf(combine(a.1, r.1), self.nodes[then].lang);
        }
        Ok(self.pair(top, start, then))
    }

    /// How often what was before is repeated, and what it then prefers.
    fn quantifier(&mut self) -> Parse<(u16, Option<u16>, u8)> {
        let prefers = |greedy| if greedy { LONGER } else { SHORTER };
        let found = match self.lex.next {
            Token::Repeat { min, max, greedy } => (min, max, prefers(greedy)),
            Token::Bound => {
                self.lex.advance()?;
                let min = self.count()?;
                let (max, range) = if self.eat(Token::Comma)? {
                    let more = matches!(self.lex.next, Token::Digit(_));
                    (more.then(|| self.count()).transpose()?, true)
                } else {
                    (Some(min), false)
                };
                let Token::EndBound { greedy } = self.lex.next else {
                    return Err(Error::Count);
                };
                if max.is_some_and(|m| m < min) {
                    return Err(Error::Count);
                }
                // `{m}` alone prefers what is in it does.
                (min, max, if range { prefers(greedy) } else { 0 })
            }
            _ => return Ok((1, Some(1), 0)),
        };
        self.lex.advance()?;
        Ok(found)
    }

    fn count(&mut self) -> Parse<u16> {
        let mut n = 0;
        while let Token::Digit(d) = self.lex.next {
            n = n * 10 + d;
            if n > DUPMAX {
                return Err(Error::Count);
            }
            self.lex.advance()?;
        }
        Ok(n as u16)
    }

    /// Drops the groups below `n` that no back reference is to, and the
    /// nodes that were for them (`removecaptures`); its flags.
    fn forget_groups(&mut self, n: usize) -> u8 {
        if self.nodes[n].flags & BRUSE == 0 {
            self.nodes[n].group = None;
            self.nodes[n].flags &= !CAP;
        }
        for child in self.nodes[n].children.clone() {
            self.nodes[n].flags |= self.forget_groups(child) & CAP;
        }
        let node = &mut self.nodes[n];
        if node.flags & (CAP | BACKR) == 0 {
            node.children.clear();
            node.op = Op::Leaf;
            node.flags &= !MIXED;
        }
        node.flags
    }
}
