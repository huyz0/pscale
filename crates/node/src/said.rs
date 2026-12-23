//! What a node says on standard error while it runs: each reason once in a while, not each time.

use std::io::Write;
use std::time::{Duration, Instant};

/// Before the same thing is said again.
const AGAIN: Duration = Duration::from_secs(600);

/// Between two things of one kind.
const APART: Duration = Duration::from_secs(5);

/// The reason of one kind said last, and when: one is not said over and over, nor two in turn.
#[derive(Default)]
pub(crate) struct Said(Option<(String, Instant)>);

impl Said {
    /// Whether `e` is to be said at `now`; then it counts as said.
    fn is_news(&mut self, e: &str, now: Instant) -> bool {
        let last = self.0.as_ref();
        let news = last.is_none_or(|(last, at)| {
            let since = now - *at;
            since >= AGAIN || last != e && since >= APART
        });
        if news {
            self.0 = Some((e.into(), now));
        }
        news
    }

    /// Says `e` unless that was said just now.
    pub(crate) fn say(&mut self, e: &str) {
        if self.is_news(e, Instant::now()) {
            let _ = writeln!(std::io::stderr(), "pscale: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_reason_is_said_every_ten_minutes_and_another_after_five_seconds() {
        let mut said = Said::default();
        let start = Instant::now();
        let mut says = |e, secs| said.is_news(e, start + Duration::from_secs(secs));
        assert!(says("a", 0) && !says("a", 1) && !says("a", 599) && says("a", 600));
        assert!(!says("a", 1_199) && says("b", 1_199));
        assert!(!says("a", 1_203) && says("a", 1_204) && !says("b", 1_208));
    }
}
