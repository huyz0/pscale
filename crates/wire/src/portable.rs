//! What a session takes along when it goes on at another node: its settings and its prepared
//! statements, as the changes that made them (decision OQ-69).
//!
//! A [movable](crate::Connection::movable) connection writes each change beside its output
//! ([`Out::state`](crate::Out::state)). Who holds the client applies those to its [`Portable`] with
//! the `ReadyForQuery` that ends them, and begins the session with it elsewhere
//! ([`Connection::begin`](crate::Connection::begin)).

use std::collections::BTreeMap;

use crate::read::Reader;

/// The settings, as the session wrote them.
const SETTINGS: u8 = b'S';
/// A statement was prepared.
const PARSED: u8 = b'P';
/// A statement was closed.
const CLOSED: u8 = b'C';
/// Every named statement was.
pub(crate) const DROPPED: u8 = b'D';
/// The open block's modes.
const MODES: u8 = b'M';

/// What a statement was prepared from, and what it answered.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct Source {
    pub(crate) sql: Box<str>,
    /// Its parameters' types, declared or found.
    pub(crate) types: Box<[u32]>,
    /// [`shape`](crate::statements) of its result.
    pub(crate) shape: u64,
}

/// Statements by name, the unnamed one's empty.
pub(crate) type Sources = BTreeMap<Box<str>, Source>;

/// What a session takes along.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Portable {
    pub(crate) settings: Vec<u8>,
    /// The open block's modes, as the session wrote them.
    pub(crate) modes: u8,
    pub(crate) statements: Sources,
}

/// Bytes that no [`Portable`] wrote.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Malformed;

fn put(to: &mut Vec<u8>, bytes: &[u8]) {
    // A message's length has 31 bits, and so has all that comes in one.
    to.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    to.extend_from_slice(bytes);
}

impl Portable {
    pub(crate) fn note_settings(to: &mut Vec<u8>, write: impl FnOnce(&mut Vec<u8>) -> bool) {
        let start = to.len();
        to.extend_from_slice(&[SETTINGS, 0, 0, 0, 0]);
        if write(to) {
            let len = (to.len() - start - 5) as u32;
            to[start + 1..start + 5].copy_from_slice(&len.to_be_bytes());
        } else {
            to.truncate(start);
        }
    }

    pub(crate) fn note_modes(to: &mut Vec<u8>, modes: u8) {
        to.extend_from_slice(&[MODES, modes]);
    }

    pub(crate) fn note_parsed(to: &mut Vec<u8>, name: &str, sql: &str, types: &[u32], shape: u64) {
        to.push(PARSED);
        put(to, name.as_bytes());
        put(to, sql.as_bytes());
        to.extend_from_slice(&(types.len() as u32).to_be_bytes());
        to.extend(types.iter().flat_map(|t| t.to_be_bytes()));
        to.extend_from_slice(&shape.to_be_bytes());
    }

    pub(crate) fn note_closed(to: &mut Vec<u8>, name: &str) {
        to.push(CLOSED);
        put(to, name.as_bytes());
    }

    /// Whether there is nothing to take along.
    pub fn is_empty(&self) -> bool {
        self.settings.is_empty() && self.modes == 0 && self.statements.is_empty()
    }

    /// Everything, as changes to an empty one.
    pub fn encode(&self, to: &mut Vec<u8>) {
        if !self.settings.is_empty() {
            to.push(SETTINGS);
            put(to, &self.settings);
        }
        if self.modes != 0 {
            Self::note_modes(to, self.modes);
        }
        for (name, s) in &self.statements {
            Self::note_parsed(to, name, &s.sql, &s.types, s.shape);
        }
    }

    /// Applies changes, in the order they were written.
    pub fn apply(&mut self, changes: &[u8]) -> Result<(), Malformed> {
        each(changes, |c| match c {
            Change::Settings(s) => {
                self.settings.clear();
                self.settings.extend_from_slice(s);
            }
            Change::Modes(m) => self.modes = m,
            Change::Parsed(name, s) => drop(self.statements.insert(name.into(), s)),
            Change::Closed(name) => drop(self.statements.remove(name)),
            Change::Dropped => self.statements.retain(|name, _| name.is_empty()),
        })
    }

    /// Applies `pending`, which is empty then.
    pub fn settle(&mut self, pending: &mut Pending) {
        let p = std::mem::take(pending);
        if let Some(s) = p.settings {
            self.settings = s;
        }
        self.modes = p.modes.unwrap_or(self.modes);
        if p.dropped {
            self.statements.retain(|name, _| name.is_empty());
        }
        for (name, s) in p.statements {
            match s {
                Some(s) => drop(self.statements.insert(name, s)),
                None => drop(self.statements.remove(&name)),
            }
        }
    }
}

/// Changes to a [`Portable`] whose `ReadyForQuery` is still to come. However many they are, it holds
/// no more than what they come to.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Pending {
    settings: Option<Vec<u8>>,
    modes: Option<u8>,
    /// The named statements from before are gone.
    dropped: bool,
    /// None for one from before that is gone.
    statements: BTreeMap<Box<str>, Option<Source>>,
}

impl Pending {
    /// Adds changes, in the order they were written, to those that wait to be applied to `to`.
    pub fn add(&mut self, changes: &[u8], to: &Portable) -> Result<(), Malformed> {
        each(changes, |c| match c {
            Change::Settings(s) => self.settings = Some(s.into()),
            Change::Modes(m) => self.modes = Some(m),
            Change::Parsed(name, s) => drop(self.statements.insert(name.into(), Some(s))),
            Change::Closed(name) => {
                let gone = self.dropped && !name.is_empty();
                if to.statements.contains_key(name) && !gone {
                    self.statements.insert(name.into(), None);
                } else {
                    self.statements.remove(name);
                }
            }
            Change::Dropped => {
                self.dropped = true;
                self.statements.retain(|name, _| name.is_empty());
            }
        })
    }
}

/// One change, as it is read.
enum Change<'a> {
    Settings(&'a [u8]),
    Modes(u8),
    Parsed(&'a str, Source),
    Closed(&'a str),
    Dropped,
}

fn each<'a>(changes: &'a [u8], mut f: impl FnMut(Change<'a>)) -> Result<(), Malformed> {
    let mut r = Reader::new(changes);
    while !r.is_empty() {
        f(match r.u8().map_err(|_| Malformed)? {
            SETTINGS => Change::Settings(bytes(&mut r)?),
            MODES => Change::Modes(r.u8().map_err(|_| Malformed)?),
            PARSED => {
                let name = text(&mut r)?;
                let sql = text(&mut r)?.into();
                let n = r.u32().map_err(|_| Malformed)? as usize;
                let types = r.bytes(n.checked_mul(4).ok_or(Malformed)?);
                let types = types.map_err(|_| Malformed)?.chunks_exact(4);
                let types = types.map(|t| u32::from_be_bytes([t[0], t[1], t[2], t[3]]));
                let types = types.collect();
                let shape = r.bytes(8).map_err(|_| Malformed)?;
                let shape = shape.iter().fold(0, |n, b| n << 8 | u64::from(*b));
                Change::Parsed(name, Source { sql, types, shape })
            }
            CLOSED => Change::Closed(text(&mut r)?),
            DROPPED => Change::Dropped,
            _ => return Err(Malformed),
        });
    }
    Ok(())
}

fn bytes<'a>(r: &mut Reader<'a>) -> Result<&'a [u8], Malformed> {
    let n = r.u32().map_err(|_| Malformed)?;
    r.bytes(n as usize).map_err(|_| Malformed)
}

fn text<'a>(r: &mut Reader<'a>) -> Result<&'a str, Malformed> {
    std::str::from_utf8(bytes(r)?).map_err(|_| Malformed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(p: &Portable) -> Vec<&str> {
        p.statements.keys().map(|k| &**k).collect()
    }

    fn settings(to: &mut Vec<u8>, s: &str) {
        Portable::note_settings(to, |to| {
            to.extend_from_slice(s.as_bytes());
            true
        });
    }

    fn some() -> Vec<u8> {
        let mut b = Vec::new();
        settings(&mut b, "old");
        Portable::note_modes(&mut b, 9);
        Portable::note_parsed(&mut b, "", "select $1", &[23, 0], u64::MAX - 1);
        Portable::note_parsed(&mut b, "a", "é", &[], 1);
        Portable::note_parsed(&mut b, "b", "", &[], 2);
        b
    }

    #[test]
    fn changes_apply_in_their_order_and_read_as_a_whole() {
        let mut p = Portable::default();
        assert!(p.is_empty());
        p.apply(&some()).unwrap();
        assert!(!p.is_empty());
        assert_eq!(names(&p), ["", "a", "b"]);
        assert_eq!(p.statements[""].types[..], [23, 0]);
        assert_eq!(p.statements[""].shape, u64::MAX - 1);
        assert_eq!(&*p.statements["a"].sql, "é");
        let mut more = Vec::new();
        // Nothing changed.
        Portable::note_settings(&mut more, |_| false);
        assert!(more.is_empty());
        Portable::note_closed(&mut more, "a");
        settings(&mut more, "new");
        p.apply(&more).unwrap();
        assert_eq!((names(&p), &p.settings[..]), (vec!["", "b"], &b"new"[..]));
        let (mut whole, mut same) = (Vec::new(), Portable::default());
        p.encode(&mut whole);
        same.apply(&whole).unwrap();
        assert_eq!((&same, same.modes), (&p, 9));
        p.apply(&[DROPPED]).unwrap();
        assert_eq!(names(&p), [""]);
        // Only settings, only statements or only modes are something too.
        for b in [
            &b"S\0\0\0\x01x"[..],
            b"P\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0",
            b"M\x01",
        ] {
            let mut p = Portable::default();
            p.apply(b).unwrap();
            assert!(!p.is_empty());
        }
    }

    /// Whatever the changes, what waits comes to the same as if it had not waited.
    #[test]
    fn what_waits_comes_to_the_same() {
        let (mut old, mut state) = (Portable::default(), 7_u32);
        old.apply(&some()).unwrap();
        for _ in 0..2000 {
            let (mut now, mut later, mut waits) = (old.clone(), old.clone(), Pending::default());
            for _ in 0..3 {
                let mut b = Vec::new();
                for _ in 0..3 {
                    state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                    let (what, name) = (state >> 16, ["", "a", "c"][(state >> 24) as usize % 3]);
                    match what % 8 {
                        0 => settings(&mut b, &what.to_string()),
                        1 => Portable::note_modes(&mut b, what as u8),
                        2 => b.push(DROPPED),
                        3 | 4 => Portable::note_closed(&mut b, name),
                        n => Portable::note_parsed(&mut b, name, &n.to_string(), &[what], 0),
                    }
                }
                now.apply(&b).unwrap();
                waits.add(&b, &old).unwrap();
            }
            later.settle(&mut waits);
            assert_eq!((later, waits), (now, Pending::default()));
        }
    }

    #[test]
    fn what_is_replaced_or_closed_does_not_wait() {
        let mut p = Portable::default();
        p.apply(&some()).unwrap();
        let mut waits = Pending::default();
        for i in 0..1000 {
            let mut b = Vec::new();
            let name = i.to_string();
            Portable::note_parsed(&mut b, &name, "x", &[], 0);
            Portable::note_closed(&mut b, &name);
            Portable::note_closed(&mut b, "a");
            settings(&mut b, &name);
            waits.add(&b, &p).unwrap();
        }
        // That `a` is gone.
        assert_eq!(waits.statements.len(), 1);
        let mut b = vec![DROPPED];
        Portable::note_closed(&mut b, "a");
        waits.add(&b, &p).unwrap();
        assert!(waits.statements.is_empty());
        p.settle(&mut waits);
        assert_eq!((names(&p), &p.settings[..]), (vec![""], &b"999"[..]));
    }

    #[test]
    fn what_no_session_wrote_is_refused() {
        let all = some();
        let whole: Vec<usize> = {
            // Where one change ends and the next begins.
            let ends = |b: &[u8]| Portable::default().apply(b).is_ok();
            (0..=all.len()).filter(|n| ends(&all[..*n])).collect()
        };
        assert_eq!(whole.len(), 6, "{whole:?}");
        assert_eq!(Portable::default().apply(b"?"), Err(Malformed));
        let not_text = b"C\0\0\0\x01\xff";
        assert_eq!(Portable::default().apply(not_text), Err(Malformed));
        // More types than bytes, however many that would be.
        let many = b"P\0\0\0\0\0\0\0\0\xff\xff\xff\xff";
        assert_eq!(Portable::default().apply(many), Err(Malformed));
    }
}
