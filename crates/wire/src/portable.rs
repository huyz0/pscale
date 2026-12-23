//! What a session takes along when it goes on at another node: its settings and its prepared
//! statements, as the changes that made them (decision OQ-69).
//!
//! A [movable](Connection::movable) connection writes each change beside its output
//! ([`Out::state`](crate::Out::state)). Who holds the client applies those to its [`Portable`] with
//! the `ReadyForQuery` that ends them, and begins the session with it elsewhere
//! ([`Connection::begin`]). Statements are prepared again when they are named.

use std::collections::BTreeMap;
use std::io;
use std::sync::Arc;

use crate::conn::{Connection, Phase, Stmt, Transport};
use crate::engine::{Block, Service, Session, StatementDesc};
use crate::error::PgError;
use crate::out::Out;
use crate::read::Reader;

/// The settings, as the session wrote them.
const SETTINGS: u8 = b'S';
/// A statement was prepared.
const PARSED: u8 = b'P';
/// A statement was closed.
const CLOSED: u8 = b'C';
/// Every named statement was.
const DROPPED: u8 = b'D';

/// What a statement was prepared from.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Source {
    /// Its text.
    pub sql: Box<str>,
    /// The parameter types the client declared.
    pub types: Box<[u32]>,
}

/// Statements by name, the unnamed one's empty.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Statements(BTreeMap<Box<str>, Source>);

impl Statements {
    pub(crate) const fn new() -> Self {
        Self(BTreeMap::new())
    }

    pub(crate) fn has(&self, name: &str) -> bool {
        self.0.contains_key(name)
    }

    pub(crate) fn drop_named(&mut self) {
        self.0.retain(|name, _| name.is_empty());
    }
}

/// What a session takes along.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Portable {
    settings: Vec<u8>,
    statements: Statements,
}

/// How a session goes on.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Resume {
    /// What it takes along.
    pub portable: Portable,
    /// The block it is in.
    pub block: Block,
    /// Whether the client was sent an error after which messages are skipped until `Sync`.
    pub skip: bool,
}

/// The error for a transaction whose data another node serves now: nothing of it was done.
pub fn moved() -> PgError {
    let e = "could not serialize access because the transaction's node no longer serves its data";
    let mut e = PgError::error(*b"40001", e);
    e.hint = Some("The transaction might succeed if retried.".into());
    e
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

    pub(crate) fn note_parsed(to: &mut Vec<u8>, name: &str, sql: &str, types: &[u32]) {
        to.push(PARSED);
        put(to, name.as_bytes());
        put(to, sql.as_bytes());
        to.extend_from_slice(&(types.len() as u32).to_be_bytes());
        to.extend(types.iter().flat_map(|t| t.to_be_bytes()));
    }

    pub(crate) fn note_closed(to: &mut Vec<u8>, name: &str) {
        to.push(CLOSED);
        put(to, name.as_bytes());
    }

    pub(crate) fn note_dropped(to: &mut Vec<u8>) {
        to.push(DROPPED);
    }

    /// Whether there is nothing to take along.
    pub fn is_empty(&self) -> bool {
        self.settings.is_empty() && self.statements.0.is_empty()
    }

    /// Everything, as changes to an empty one.
    pub fn encode(&self, to: &mut Vec<u8>) {
        if !self.settings.is_empty() {
            to.push(SETTINGS);
            put(to, &self.settings);
        }
        for (name, s) in &self.statements.0 {
            Self::note_parsed(to, name, &s.sql, &s.types);
        }
    }

    /// Applies changes, in the order they were written.
    pub fn apply(&mut self, changes: &[u8]) -> Result<(), Malformed> {
        let mut r = Reader::new(changes);
        while !r.is_empty() {
            match r.u8().map_err(|_| Malformed)? {
                SETTINGS => {
                    self.settings.clear();
                    self.settings.extend_from_slice(bytes(&mut r)?);
                }
                PARSED => {
                    let name = text(&mut r)?;
                    let sql = text(&mut r)?.into();
                    let n = r.u32().map_err(|_| Malformed)? as usize;
                    let types = r.bytes(n.checked_mul(4).ok_or(Malformed)?);
                    let types = types.map_err(|_| Malformed)?.chunks_exact(4);
                    let types = types.map(|t| u32::from_be_bytes([t[0], t[1], t[2], t[3]]));
                    let source = Source {
                        sql,
                        types: types.collect(),
                    };
                    self.statements.0.insert(name.into(), source);
                }
                CLOSED => {
                    self.statements.0.remove(text(&mut r)?);
                }
                DROPPED => self.statements.drop_named(),
                _ => return Err(Malformed),
            }
        }
        Ok(())
    }
}

/// Forgets the named statements once the session dropped them, whether or not what ran then failed.
pub(crate) fn forget<S: Service>(
    session: &mut S::Session,
    all: &mut BTreeMap<Box<str>, Stmt<S>>,
    recalled: &mut Statements,
    out: &mut Out,
    movable: bool,
) {
    if session.dropped_statements() {
        all.clear();
        recalled.drop_named();
        if movable {
            Portable::note_dropped(&mut out.state);
        }
    }
}

fn bytes<'a>(r: &mut Reader<'a>) -> Result<&'a [u8], Malformed> {
    let n = r.u32().map_err(|_| Malformed)?;
    r.bytes(n as usize).map_err(|_| Malformed)
}

fn text<'a>(r: &mut Reader<'a>) -> Result<&'a str, Malformed> {
    std::str::from_utf8(bytes(r)?).map_err(|_| Malformed)
}

impl<S: Service> Connection<S> {
    /// The same connection for a session that may go on at another node:
    /// [`process`](Connection::process) stops once the client has said who it is, for the caller to
    /// [`begin`](Connection::begin) the session, and stops again when the session cannot go on here.
    #[must_use]
    pub fn movable(mut self) -> Self {
        self.movable = true;
        self
    }

    /// Who the client said it is.
    pub fn startup(&self) -> &crate::startup::Startup {
        &self.startup
    }

    /// Opens the session of a client that has said who it is: here, or to another node, whose
    /// `startup` this is given then. A new one's first messages wait in the output for the next
    /// [`process`](Connection::process); to one that goes on nothing is said.
    ///
    /// The error is one to send, or to try another node after.
    pub async fn begin(&mut self, svc: &S, resume: Option<Resume>) -> Result<(), PgError> {
        let cancel = self.cancel.clone();
        let mut session = svc.open(&self.startup, self.config.pid, cancel).await?;
        match resume {
            None => {
                let out = &mut self.out;
                session.parameter_status(&mut |name, value| out.parameter_status(name, value));
                out.backend_key(self.config.pid, self.config.key);
                out.ready(session.tx_status());
                // It answers no message.
                out.settled = 0;
            }
            Some(r) => {
                session.resume(&r.portable.settings, r.block)?;
                self.recalled = r.portable.statements;
                self.skip_until_sync = r.skip;
            }
        }
        self.session = Some(session);
        self.phase = Phase::Ready;
        Ok(())
    }

    /// Sends what [`begin`](Connection::begin) left in the output, even if that is nothing.
    pub async fn greet<T: Transport>(&mut self, to: &mut T) -> io::Result<()> {
        to.send(&mut self.out).await?;
        self.out.clear();
        Ok(())
    }

    /// The same as `self` after the client has said who it is, where that was elsewhere.
    #[must_use]
    pub fn authenticated(mut self, startup: crate::startup::Startup) -> Self {
        self.startup = startup;
        self
    }

    /// Whether the session cannot take the message that begins at `pos`.
    pub(crate) fn has_moved(&self, pos: usize) -> bool {
        self.movable
            && !self.skip_until_sync
            && pos < self.input.len()
            && self.session.as_ref().is_some_and(|s| !s.serves())
    }

    /// Keeps what was prepared as `name`.
    pub(crate) fn keep(
        &mut self,
        name: &str,
        stmt: <S::Session as Session>::Statement,
        desc: StatementDesc,
    ) {
        let desc = Arc::new(desc);
        let stmt = Stmt { stmt, desc };
        if name.is_empty() {
            self.unnamed_statement = Some(stmt);
        } else {
            self.statements.insert(name.into(), stmt);
        }
    }

    /// Notes that statement `name` is no more.
    pub(crate) fn note_closed(&mut self, name: &str) {
        self.recalled.0.remove(name);
        if self.movable {
            Portable::note_closed(&mut self.out.state, name);
        }
    }

    /// Prepares statement `name` again if it was prepared elsewhere.
    pub(crate) async fn recall(&mut self, name: &str) -> Result<(), PgError> {
        let Some(source) = self.recalled.0.get(name) else {
            return Ok(());
        };
        let session = self
            .session
            .as_mut()
            .unwrap_or_else(|| unreachable!("a ready connection has a session"));
        let (stmt, desc) = session.parse(&source.sql, &source.types).await?;
        self.keep(name, stmt, desc);
        self.recalled.0.remove(name);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(p: &Portable) -> Vec<&str> {
        p.statements.0.keys().map(|k| &**k).collect()
    }

    fn some() -> Vec<u8> {
        let mut b = Vec::new();
        Portable::note_settings(&mut b, |to| {
            to.extend_from_slice(b"old");
            true
        });
        Portable::note_parsed(&mut b, "", "select $1", &[23, 0]);
        Portable::note_parsed(&mut b, "a", "é", &[]);
        Portable::note_parsed(&mut b, "b", "", &[]);
        b
    }

    #[test]
    fn changes_apply_in_their_order_and_read_as_a_whole() {
        let mut p = Portable::default();
        assert!(p.is_empty());
        p.apply(&some()).unwrap();
        assert!(!p.is_empty());
        assert_eq!(names(&p), ["", "a", "b"]);
        assert_eq!(p.statements.0[""].types[..], [23, 0]);
        assert_eq!(&*p.statements.0["a"].sql, "é");
        let mut more = Vec::new();
        // Nothing changed.
        Portable::note_settings(&mut more, |_| false);
        assert!(more.is_empty());
        Portable::note_closed(&mut more, "a");
        Portable::note_settings(&mut more, |to| {
            to.extend_from_slice(b"new");
            true
        });
        p.apply(&more).unwrap();
        assert_eq!((names(&p), &p.settings[..]), (vec!["", "b"], &b"new"[..]));
        let (mut whole, mut same) = (Vec::new(), Portable::default());
        p.encode(&mut whole);
        same.apply(&whole).unwrap();
        assert_eq!(same, p);
        let mut all = Vec::new();
        Portable::note_dropped(&mut all);
        p.apply(&all).unwrap();
        assert_eq!(names(&p), [""]);
        // Only settings, or only statements, are something too.
        for b in [&b"S\0\0\0\x01x"[..], b"P\0\0\0\0\0\0\0\0\0\0\0\0"] {
            let mut p = Portable::default();
            p.apply(b).unwrap();
            assert!(!p.is_empty());
        }
    }

    #[test]
    fn what_no_session_wrote_is_refused() {
        let all = some();
        let whole: Vec<usize> = {
            // Where one change ends and the next begins.
            let ends = |b: &[u8]| Portable::default().apply(b).is_ok();
            (0..=all.len()).filter(|n| ends(&all[..*n])).collect()
        };
        assert_eq!(whole.len(), 5, "{whole:?}");
        assert_eq!(Portable::default().apply(b"?"), Err(Malformed));
        let not_text = b"C\0\0\0\x01\xff";
        assert_eq!(Portable::default().apply(not_text), Err(Malformed));
        // More types than bytes, however many that would be.
        let many = b"P\0\0\0\0\0\0\0\0\xff\xff\xff\xff";
        assert_eq!(Portable::default().apply(many), Err(Malformed));
    }
}
