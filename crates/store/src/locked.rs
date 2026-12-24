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
        if let Some(member) = &all.member {
            self.post(member);
        }
        if sooner {
            self.state = None;
            all.wake_due();
        }
    }
}

impl Locked<'_> {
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
