//! The time a store's groups are told, and the wait of one that opens.

use std::io;
use std::time::Duration;

use pscale_clock::Bounds;
use pscale_sim::{Clock, SimTime};
use pscale_txn::Replica;

use crate::group::{Group, State};

/// Ticks a sole voter needs at most to elect itself, wait out a lease and serve.
const START_TICKS: usize = 10_000;
/// How long one that leads and may not serve yet sleeps between them.
const SETTLES: Duration = Duration::from_millis(1);

/// The machine's clock, and how wrong it is at most if that is known.
pub(crate) struct Time {
    pub(crate) clock: Box<dyn Clock + Send + Sync>,
    pub(crate) error: Option<Duration>,
}

impl Time {
    pub(crate) fn now(&self) -> SimTime {
        self.clock.now()
    }

    /// Tells `replica` what time it is, as every call on it needs first.
    #[inline]
    pub(crate) fn tell(&self, replica: &mut Replica) {
        self.say(self.now(), replica);
    }

    /// The same for all groups of a node.
    pub(crate) fn tell_all(&self, groups: &mut [Group]) {
        let now = self.now();
        groups
            .iter_mut()
            .for_each(|g| self.say(now, &mut g.replica));
    }

    #[inline]
    fn say(&self, now: SimTime, replica: &mut Replica) {
        match self.error {
            Some(e) => replica.advance_within(Bounds::around(now, e)),
            None => replica.advance(now),
        }
    }
}

/// Ticks until this node leads and serves: a sole voter waits for nobody, so its clock may run
/// ahead of the wall's.
pub(crate) fn elect(s: &mut State, clock: &Time) -> io::Result<()> {
    for _ in 0..START_TICKS {
        clock.tell(&mut s.groups[0].replica);
        s.call(|node, host| node.tick(host));
        while std::mem::take(&mut s.io.sync) {
            s.call(|node, host| node.synced(host))?;
        }
        if s.stopped {
            let e = format!("the log does not replay: {}", s.why());
            return Err(io::Error::other(e));
        }
        if s.groups[0].replica.shared().is_some() {
            return Ok(());
        }
        if s.groups[0].replica.waits_to_show() {
            // For commits of a spread database that are not to be shown yet: time does it.
            std::thread::sleep(SETTLES);
        }
    }
    Err(io::Error::other("the group did not elect this node"))
}
