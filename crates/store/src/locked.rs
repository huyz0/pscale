//! The store's lock while it is held.

use std::ops::{Deref, DerefMut};
use std::sync::RwLockWriteGuard;

use crate::group::State;
use crate::member::Member;
use crate::store::Shared;

/// The lock. What the node had to send meanwhile goes out once it is free.
pub(crate) struct Locked<'a> {
    pub(crate) state: Option<RwLockWriteGuard<'a, State>>,
    pub(crate) all: &'a Shared,
    /// Who holds it has nothing else to do.
    pub(crate) idle: bool,
}

const HELD: &str = "held until dropped";

impl Deref for Locked<'_> {
    type Target = State;
    #[inline]
    fn deref(&self) -> &State {
        self.state.as_ref().expect(HELD)
    }
}

impl DerefMut for Locked<'_> {
    #[inline]
    fn deref_mut(&mut self) -> &mut State {
        self.state.as_mut().expect(HELD)
    }
}

impl Drop for Locked<'_> {
    #[inline]
    fn drop(&mut self) {
        let all = self.all;
        let sooner = self.shows.is_some() && all.note_due(self);
        // A write left to another, and an answer, may be for a task that only this thread can run.
        let busy = self.woke || self.flushing || self.io.sync || self.node.has_open_window();
        let idle = self.idle && !busy;
        match &all.member {
            Some(member) => self.post(member),
            None => self.state = None,
        }
        if sooner {
            all.wake_due(idle);
        }
    }
}

impl Locked<'_> {
    /// Lets go of it, for a thread that has no answer to give and nothing else to do: it may sleep for the
    /// clocks then ([`Shared::wake_due`]).
    pub(crate) fn rest(mut self) {
        self.idle = true;
    }

    fn post(&mut self, member: &Member) {
        let out = std::mem::take(&mut self.io.out);
        let said = std::mem::take(&mut self.said);
        let asked = std::mem::take(&mut self.asked);
        let asks = !self.io.asks.is_empty();
        self.state = None;
        member.send(&out);
        member.tell(&said);
        asked.iter().for_each(|(part, m)| part.vote(*m));
        if asks {
            member.asked.notify_one();
        }
    }
}
