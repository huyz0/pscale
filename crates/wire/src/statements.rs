//! A connection's prepared statements.
//!
//! Those of a session that came from another node are prepared again when they are named.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::engine::{Change, Named, Service, Session, StatementDesc};
use crate::error::{PgError, code};
use crate::portable::{DROPPED, Portable, Sources};

/// The most that the statements of one session take along, their names and texts together. The engine
/// bounds what they take in it; this is what the node that holds the client keeps of them.
const MAX_STATEMENTS: usize = 128 << 20;

/// A number that two results of the same columns have in common, and others do not: FNV-1a, which
/// is the same in every build.
fn shape(d: &StatementDesc) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325_u64;
    let mut add = |b: &[u8]| {
        for b in b {
            h = (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3);
        }
    };
    for f in d.fields.iter().flatten() {
        add(f.name.as_bytes());
        add(&[0]);
        add(&f.type_oid.to_be_bytes());
        add(&f.type_modifier.to_be_bytes());
    }
    // None is not the same as no columns.
    add(&[u8::from(d.fields.is_some())]);
    h
}

/// A statement as the session prepared it.
pub(crate) struct Stmt<S: Service> {
    pub(crate) stmt: <S::Session as Session>::Statement,
    pub(crate) desc: Arc<StatementDesc>,
    /// What it takes along.
    bytes: usize,
}

/// A connection's prepared statements.
pub(crate) struct Statements<S: Service> {
    named: BTreeMap<Box<str>, Stmt<S>>,
    unnamed: Option<Stmt<S>>,
    /// Those prepared elsewhere, which are prepared again when they are named.
    recalled: Sources,
    /// What they take along together.
    bytes: usize,
}

impl<S: Service> Statements<S> {
    pub(crate) const fn new() -> Self {
        Statements {
            named: BTreeMap::new(),
            unnamed: None,
            recalled: BTreeMap::new(),
            bytes: 0,
        }
    }

    pub(crate) fn recall(&mut self, all: Sources, session: &mut S::Session) {
        for (name, s) in all.iter().filter(|(name, _)| !name.is_empty()) {
            session.note_statement(name, Named::Elsewhere(&s.sql, &s.types));
        }
        self.bytes = all.iter().map(|(n, s)| size(n, &s.sql, &s.types)).sum();
        self.recalled = all;
    }

    pub(crate) fn has(&self, name: &str) -> bool {
        self.recalled.contains_key(name) || self.get(name).is_some()
    }

    pub(crate) fn get(&self, name: &str) -> Option<&Stmt<S>> {
        if name.is_empty() {
            self.unnamed.as_ref()
        } else {
            self.named.get(name)
        }
    }

    pub(crate) fn get_mut(&mut self, name: &str) -> Option<&mut Stmt<S>> {
        if name.is_empty() {
            self.unnamed.as_mut()
        } else {
            self.named.get_mut(name)
        }
    }

    fn put(&mut self, name: &str, s: Stmt<S>) {
        if name.is_empty() {
            self.unnamed = Some(s);
        } else {
            self.named.insert(name.into(), s);
        }
    }

    /// Keeps what was prepared from `sql` as `name`, which has none; notes it in `to`, if given.
    pub(crate) fn add(
        &mut self,
        name: &str,
        sql: &str,
        (stmt, desc): (<S::Session as Session>::Statement, StatementDesc),
        to: Option<&mut Vec<u8>>,
    ) -> Result<(), PgError> {
        let bytes = if to.is_some() {
            size(name, sql, &desc.params)
        } else {
            0
        };
        if self.bytes + bytes > MAX_STATEMENTS {
            let e = "The texts of a session's statements are too large to take along.";
            return Err(PgError::error(code::OUT_OF_MEMORY, "out of memory").with_detail(e));
        }
        self.bytes += bytes;
        if let Some(to) = to {
            Portable::note_parsed(to, name, sql, &desc.params, shape(&desc));
        }
        let desc = Arc::new(desc);
        self.put(name, Stmt { stmt, desc, bytes });
        Ok(())
    }

    /// Forgets statement `name`, and notes that in `to`, if given.
    pub(crate) fn remove(&mut self, name: &str, to: Option<&mut Vec<u8>>) {
        let was = if name.is_empty() {
            self.unnamed.take()
        } else {
            self.named.remove(name)
        };
        let bytes = match (was, self.recalled.remove(name)) {
            (Some(s), _) => s.bytes,
            (None, Some(s)) => size(name, &s.sql, &s.types),
            (None, None) => return,
        };
        self.bytes -= bytes;
        if let Some(to) = to {
            Portable::note_closed(to, name);
        }
    }

    fn clear(&mut self, to: Option<&mut Vec<u8>>) {
        self.named.clear();
        self.recalled.retain(|name, _| name.is_empty());
        let unnamed = self.recalled.values().map(|s| size("", &s.sql, &s.types));
        self.bytes = unnamed.sum::<usize>() + self.unnamed.as_ref().map_or(0, |s| s.bytes);
        if let Some(to) = to {
            to.push(DROPPED);
        }
    }

    /// Makes and forgets the named ones that the session's commands did, whether or not what ran
    /// then failed.
    pub(crate) fn follow(
        &mut self,
        session: &mut S::Session,
        mut to: Option<&mut Vec<u8>>,
    ) -> Result<(), PgError> {
        while let Some(change) = session.changed_statement() {
            let to = to.as_deref_mut();
            match change {
                Change::Prepared {
                    name,
                    sql,
                    statement,
                    desc,
                } => self.add(&name, &sql, (statement, desc), to)?,
                Change::Dropped(name) => self.remove(&name, to),
                Change::DroppedAll => self.clear(to),
            }
        }
        Ok(())
    }

    /// Prepares statement `name` again if it was prepared elsewhere.
    pub(crate) async fn again(
        &mut self,
        name: &str,
        session: &mut S::Session,
    ) -> Result<(), PgError> {
        let Some(s) = self.recalled.get(name) else {
            return Ok(());
        };
        let (stmt, desc) = session.parse(&s.sql, &s.types).await?;
        if shape(&desc) != s.shape {
            // The client may still have the old one's description.
            let e = "cached plan must not change result type";
            return Err(PgError::error(code::FEATURE_NOT_SUPPORTED, e));
        }
        let bytes = size(name, &s.sql, &s.types);
        let desc = Arc::new(desc);
        if !name.is_empty() {
            session.note_statement(name, Named::Here(&stmt));
        }
        self.recalled.remove(name);
        self.put(name, Stmt { stmt, desc, bytes });
        Ok(())
    }
}

/// The bytes that a statement takes along.
fn size(name: &str, sql: &str, types: &[u32]) -> usize {
    name.len() + sql.len() + size_of_val(types)
}
