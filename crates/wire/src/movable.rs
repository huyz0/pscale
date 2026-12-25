//! Connections whose session may go on at another node (decision OQ-69).

use std::io;

use crate::conn::{Connection, Phase, Slot, Transport};
use crate::engine::{Block, Named, Service, Session, TxStatus};
use crate::error::PgError;
use crate::portable::Portable;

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
        let mut session = match &resume {
            None => svc.open(&self.startup, self.config.pid, cancel).await?,
            Some(_) => svc.reopen(&self.startup, self.config.pid, cancel).await?,
        };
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
                session.resume(&r.portable.settings, r.block, r.portable.modes)?;
                self.prepared.recall(r.portable.statements, &mut session);
                self.skip_until_sync = r.skip;
            }
        }
        self.session = Some(session);
        self.at_ready = true;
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
        // One that ran is no more use: drivers leave that of their `BEGIN`. One of a block before
        // this one is gone already.
        let is_of_use = |s: &S::Session, p: &Slot<S>| !p.ran && s.has_portal(&p.portal);
        let mut portals = self.portals.values().chain(&self.unnamed_portal);
        self.movable
            && !self.skip_until_sync
            && pos < self.input.len()
            // The client's node knows of settings and of a block what the last `ReadyForQuery` told.
            && self.at_ready
            && self.session.as_ref().is_some_and(|s| {
                // A portal does not go along with a block that has only begun.
                !s.serves() && !portals.any(|p| is_of_use(s, p))
            })
    }

    /// Forgets statement `name`.
    pub(crate) fn forget(&mut self, name: &str) {
        let to = self.movable.then_some(&mut self.out.state);
        self.prepared.remove(name, to);
        if let (false, Some(session)) = (name.is_empty(), &mut self.session) {
            session.note_statement(name, Named::Closed);
        }
    }

    /// Prepares statement `name` again if it was prepared elsewhere.
    pub(crate) async fn recall(&mut self, name: &str) -> Result<(), PgError> {
        match &mut self.session {
            Some(s) => self.prepared.again(name, s).await,
            None => Ok(()),
        }
    }

    /// Notes what a session takes along with the `ReadyForQuery` to come.
    pub(crate) fn note_ready(&mut self, status: TxStatus) {
        if let Some(session) = self.session.as_mut()
            && self.movable
        {
            let to = &mut self.out.state;
            // Also in a block: the one before it, to which it was chained, may have changed them.
            Portable::note_settings(to, |to| session.export(to));
            if status != TxStatus::Idle {
                Portable::note_modes(to, session.modes());
            }
        }
    }
}
