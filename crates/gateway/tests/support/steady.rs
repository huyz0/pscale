//! Recorded sessions against a server of several nodes. On a busy machine a group may change its leader at any
//! time, and what was under way in it fails then, which Postgres never did.
#![allow(dead_code)]

use std::fmt::Write as _;
use std::io::Write as _;

/// How often sessions are run whose servers' groups change their leaders.
const TRIES: usize = 3;

/// A server that sessions run at.
pub trait Served {
    /// Which node leads each of its groups, and in which term: group, node, term. Waits for a group that nobody
    /// leads, and leaves it out if that lasts. None if it has no such groups.
    fn led(&self) -> Vec<(u64, u64, u64)> {
        Vec::new()
    }
}

/// What came of some sessions.
#[derive(Default)]
pub struct Ran<T> {
    pub of: T,
    /// How they answered otherwise than recorded: nothing if they did not.
    pub wrong: String,
    /// Whether it began with an answer that [`is_left`].
    pub left: bool,
}

/// Whether a line of an answer says that a group's leader is another now, be it the session's group or that of a
/// part of its transaction: that nothing was done, or that this is not known.
pub fn is_left(line: &str) -> bool {
    let says = [
        "| C 40001 | M could not serialize access because the transaction's node no longer serves its data",
        "| C 40001 | M could not serialize access due to a leader change",
        "| C 08007 |",
    ];
    line.starts_with("error") && says.iter().any(|s| line.contains(s))
}

/// Whether some group is led in a later term than before, and none that was led then has lost its leader for good.
fn changed(before: &[(u64, u64, u64)], after: &[(u64, u64, u64)]) -> bool {
    let now = |group| after.iter().filter(|l| l.0 == group).map(|l| l.2).max();
    let led = before.iter().all(|l| now(l.0).is_some());
    led && before.iter().any(|l| now(l.0) > Some(l.2))
}

/// Runs sessions at a server that `start` makes. If they go wrong because a group changed its leader, they
/// run once more at another: only if the first wrong answer says so, and a group is
/// indeed led in a later term than before. Any other wrong answer stands, and so does one of the last try.
pub fn run<S: Served, T>(
    name: &str,
    start: impl Fn() -> (String, S),
    sessions: impl Fn(&str) -> Ran<T>,
) -> (T, String) {
    for tried in 1.. {
        let (addr, server) = start();
        let before = server.led();
        let mut ran = sessions(&addr);
        if ran.wrong.is_empty() || !ran.left {
            return (ran.of, ran.wrong);
        }
        let after = server.led();
        if !changed(&before, &after) {
            let _ = writeln!(ran.wrong, "{name}: led by {before:?}, then by {after:?}");
            return (ran.of, ran.wrong);
        }
        let how = format!("{name}: leaders changed from {before:?} to {after:?}");
        if tried == TRIES {
            let _ = writeln!(ran.wrong, "{how}, as in every one of {TRIES} runs");
            return (ran.of, ran.wrong);
        }
        let _ = writeln!(std::io::stdout(), "{how}: run once more\n{}", ran.wrong);
    }
    unreachable!("the last try returns")
}
