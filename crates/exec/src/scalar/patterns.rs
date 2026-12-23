//! The regular expressions a query has read. One is read once and kept
//! with what it has learnt from the texts it met, for the next rows.

use std::cell::{Cell, RefCell};
use std::sync::Arc;

use pscale_regex::{Error, Flags, Regex, Search, Span};

use super::eval::Env;
use crate::error::{ExecError, Result, SqlState};
use crate::interrupt::Interrupt;
use crate::memory::Reservation;

/// The most that are kept, as many as Postgres does.
const MOST: usize = 32;

/// Memory that reading a pattern takes for each byte of it, about.
pub(super) const READING: usize = 64;

/// How often [`Patterns::brief`] lets all searches ask whether to go on.
/// Between two questions one may read its whole text, or go over its whole
/// pattern, so with [`SHORT`] and [`SMALL`] this is tens of milliseconds
/// at most.
const BRIEF: u32 = 1 << 10;

/// The longest text that [`Patterns::brief`] has searched.
const SHORT: usize = 4 << 10;

/// The largest compiled pattern it searches with; larger ones count as a
/// question for each so many bytes too, as compiling one takes long.
const SMALL: usize = 32 << 10;

/// The regular expressions of one query, and when to give up matching.
#[derive(Debug, Default)]
pub struct Patterns {
    until: Until,
    kept: RefCell<Kept>,
}

#[derive(Debug, Default)]
enum Until {
    /// Matching goes on to its end.
    #[default]
    Done,
    /// Someone asks the query to stop.
    Asked(Arc<Interrupt>),
    /// So many more questions.
    Times(Cell<u32>),
}

impl Until {
    fn over(&self) -> bool {
        match self {
            Until::Done => false,
            Until::Asked(i) => i.get().is_some(),
            Until::Times(left) => {
                left.set(left.get().saturating_sub(1));
                left.get() == 0
            }
        }
    }

    /// Whether to leave a search to the query, whose pattern takes `size`
    /// bytes compiled and whose text is so long.
    fn leaves(&self, size: usize, text: usize) -> bool {
        matches!(self, Until::Times(_)) && (size > SMALL || text > SHORT)
    }

    /// What the caller is told of a search that failed.
    fn error(&self, e: Error, what: &str) -> ExecError {
        match (e, self) {
            (Error::Stopped, Until::Asked(i)) if let Some(r) = i.get() => r.error(),
            // As for a value there is no room for: the query computes it.
            (Error::Stopped, _) => ExecError::new(SqlState::OutOfMemory, "out of time"),
            _ => ExecError::new(SqlState::InvalidRegularExpression, format!("{what}: {e}")),
        }
    }
}

#[derive(Debug, Default)]
struct Kept {
    all: Vec<One>,
    /// The one used last, which most rows use again.
    last: usize,
    /// The one that makes room for the next.
    oldest: usize,
}

#[derive(Debug)]
struct One {
    pattern: Box<str>,
    flags: Flags,
    regex: Regex,
    /// The last match and its groups.
    spans: Box<[Option<Span>]>,
    held: Option<Reservation>,
}

impl One {
    fn is(&self, pattern: &[u8], flags: Flags) -> bool {
        self.flags == flags && self.pattern.as_bytes() == pattern
    }

    fn read(pattern: &[u8], flags: Flags, until: &Until, env: &Env<'_>) -> Result<One> {
        if matches!(until, Until::Times(left) if left.get() == 0) {
            return Err(until.error(Error::Stopped, ""));
        }
        let mut held = env.budget.map(|b| b.reservation());
        if let Some(held) = &mut held {
            held.grow(pattern.len().saturating_mul(READING))?;
        }
        let pattern = utf8(pattern)?;
        let regex = Regex::new(pattern, flags, &|| until.over())
            .map_err(|e| until.error(e, "invalid regular expression"))?;
        if let Until::Times(left) = until {
            left.set(left.get().saturating_sub((regex.size() / SMALL) as u32));
        }
        let mut one = One {
            pattern: pattern.into(),
            flags,
            spans: vec![None; regex.groups() + 1].into(),
            regex,
            held,
        };
        one.charge()?;
        Ok(one)
    }

    /// Counts the memory it takes now.
    fn charge(&mut self) -> Result<()> {
        let Some(held) = &mut self.held else {
            return Ok(());
        };
        let bytes = self.pattern.len() + size_of_val(&self.spans[..]) + self.regex.size();
        match held.bytes() == bytes {
            true => Ok(()),
            false => held.resize(bytes),
        }
    }

    fn run<R>(
        &mut self,
        text: &[u8],
        until: &Until,
        f: impl FnOnce(&mut Matches<'_>) -> Result<R>,
    ) -> Result<R> {
        if until.leaves(self.regex.size(), text.len()) {
            return Err(until.error(Error::Stopped, ""));
        }
        let groups = self.regex.groups();
        let halt = || until.over();
        f(&mut Matches {
            groups,
            spans: &mut self.spans,
            search: self.regex.search(utf8(text)?, &halt),
            until,
        })
    }
}

/// A `text` is UTF-8; this says so to the compiler.
fn utf8(b: &[u8]) -> Result<&str> {
    std::str::from_utf8(b)
        .map_err(|_| ExecError::new(SqlState::DataCorrupted, "a text that is not UTF-8"))
}

impl Patterns {
    /// None yet; `interrupt` ends their matching.
    pub fn new(interrupt: Option<Arc<Interrupt>>) -> Patterns {
        Patterns {
            until: interrupt.map_or(Until::Done, Until::Asked),
            kept: RefCell::default(),
        }
    }

    /// For planning: searches that take long together, or read a long text,
    /// fail as one without memory does, and are left to the query, which can
    /// be cancelled.
    pub(crate) fn brief() -> Patterns {
        Patterns {
            until: Until::Times(Cell::new(BRIEF)),
            kept: RefCell::default(),
        }
    }

    /// Forgets the patterns, not how often they asked.
    pub(crate) fn forget(&self) {
        self.kept.take();
    }
}

/// Whether other work of a query may go on, or its error; matching asks for
/// itself.
pub(crate) fn go_on(env: &Env<'_>) -> Result<()> {
    match env.patterns {
        Some(p) if p.until.over() => Err(p.until.error(Error::Stopped, "")),
        _ => Ok(()),
    }
}

/// Has `f` look for `pattern` in `text`.
pub(crate) fn matching<R>(
    env: &Env<'_>,
    pattern: &[u8],
    flags: Flags,
    text: &[u8],
    f: impl FnOnce(&mut Matches<'_>) -> Result<R>,
) -> Result<R> {
    let Some(Patterns { until, kept }) = env.patterns else {
        let until = &Until::Done;
        return One::read(pattern, flags, until, env)?.run(text, until, f);
    };
    let kept = &mut *kept.borrow_mut();
    if !kept
        .all
        .get(kept.last)
        .is_some_and(|k| k.is(pattern, flags))
    {
        kept.last = match kept.all.iter().position(|k| k.is(pattern, flags)) {
            Some(at) => at,
            None => {
                let one = One::read(pattern, flags, until, env).or_else(|e| match e.state {
                    SqlState::OutOfMemory if !kept.all.is_empty() => {
                        *kept = Kept::default();
                        One::read(pattern, flags, until, env)
                    }
                    _ => Err(e),
                })?;
                kept.add(one)
            }
        };
    }
    let one = &mut kept.all[kept.last];
    let found = one.run(text, until, f);
    if one.charge().is_err() {
        // There is no room for what it has learnt.
        *kept = Kept::default();
    }
    found
}

impl Kept {
    /// Keeps another, in place of the oldest if there are too many.
    fn add(&mut self, one: One) -> usize {
        if self.all.len() < MOST {
            self.all.push(one);
            return self.all.len() - 1;
        }
        let at = self.oldest;
        self.all[at] = one;
        self.oldest = (at + 1) % MOST;
        at
    }
}

/// The matches of a pattern in a text.
pub(crate) struct Matches<'a> {
    groups: usize,
    spans: &'a mut [Option<Span>],
    search: Search<'a>,
    until: &'a Until,
}

impl Matches<'_> {
    /// How many groups the pattern has.
    pub(crate) fn groups(&self) -> usize {
        self.groups
    }

    /// Whether there is one.
    pub(crate) fn any(&mut self) -> Result<bool> {
        self.search.is_match().map_err(|e| self.error(e))
    }

    /// Finds the first from byte `from` on, and what its first `groups`
    /// groups are.
    pub(crate) fn find(&mut self, from: usize, groups: usize) -> Result<Option<Span>> {
        let spans = &mut self.spans[..=groups];
        match self.search.find(from, spans) {
            Ok(_) => Ok(self.spans[0]),
            Err(e) => Err(self.error(e)),
        }
    }

    /// Group `n` of the last match, or for `0` all of it.
    pub(crate) fn group(&self, n: usize) -> Option<Span> {
        self.spans[n]
    }

    #[cold]
    fn error(&self, e: Error) -> ExecError {
        self.until.error(e, "regular expression failed")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::expr::{Expr, Folding, Func};
    use crate::interrupt::Reason;
    use crate::memory::MemoryBudget;
    use crate::scalar::eval::eval_row;
    use crate::types::{Datum, TypeKind};

    fn text(s: &str) -> Expr {
        Expr::lit(Datum::Text(s.into()))
    }

    /// `s ~ p`
    fn matches(s: &str, p: &str) -> Expr {
        Expr::Func {
            func: Func::named("textregexeq", &[TypeKind::Text; 2]).unwrap(),
            args: vec![text(s), text(p)],
        }
    }

    /// Takes a while: the text is odd, and every way to part it is tried.
    fn slow() -> Expr {
        matches(&"a".repeat(201), r"^(a+)(a+)(a+)(a+)\1\2\3\4$")
    }

    #[test]
    fn a_kept_pattern_counts_what_it_takes() {
        let budget = MemoryBudget::new(64 << 20);
        let patterns = Patterns::new(None);
        let env = Env {
            budget: Some(&budget),
            patterns: Some(&patterns),
            ..Env::default()
        };
        // Its automaton grows with what it reads.
        for s in ["x", "abcab", "the quick brown fox 123 jumps"] {
            eval_row(&matches(s, "([a-z]+) ([0-9]+)"), &[], &env).unwrap();
            let kept = patterns.kept.borrow();
            let one = &kept.all[0];
            let spans = 3 * size_of::<Option<Span>>();
            let takes = one.pattern.len() + spans + one.regex.size();
            assert_eq!(one.held.as_ref().unwrap().bytes(), takes);
            assert_eq!(budget.used(), takes);
        }
    }

    #[test]
    fn as_many_as_postgres_keeps_are_kept() {
        let budget = MemoryBudget::new(64 << 20);
        let patterns = Patterns::new(None);
        let env = Env {
            budget: Some(&budget),
            patterns: Some(&patterns),
            ..Env::default()
        };
        for round in 0..3 {
            for n in 0..MOST + 8 {
                let hit = eval_row(&matches(&format!("x{n}y"), &format!("x{n}y")), &[], &env);
                assert_eq!(hit, Ok(Datum::Bool(true)));
                let kept = patterns.kept.borrow();
                let all = (round * (MOST + 8) + n + 1).min(MOST);
                assert_eq!(kept.all.len(), all);
                assert_eq!(*kept.all[kept.last].pattern, format!("x{n}y"));
            }
        }
        let bytes = |k: &Kept| -> usize {
            let held = k.all.iter().filter_map(|k| k.held.as_ref());
            held.map(Reservation::bytes).sum()
        };
        assert_eq!(budget.used(), bytes(&patterns.kept.borrow()));
        assert!(budget.used() > MOST * 100);
        // The same pattern with other flags is another.
        let last = patterns.kept.borrow().last;
        matching(&env, b"x0y", Flags::ICASE, b"X0Y", |m| m.any()).unwrap();
        assert_ne!(patterns.kept.borrow().last, last);
        drop(patterns);
        assert_eq!(budget.used(), 0);
    }

    #[test]
    fn those_kept_make_room_for_another() {
        let budget = MemoryBudget::new(300 << 10);
        let patterns = Patterns::new(None);
        let env = Env {
            budget: Some(&budget),
            patterns: Some(&patterns),
            ..Env::default()
        };
        for n in 0..40 {
            let long = format!("({n}|{}){{1,20}}", "abcdefgh".repeat(20));
            let hit = eval_row(&matches(&format!("{n}"), &long), &[], &env);
            assert_eq!(hit, Ok(Datum::Bool(true)));
        }
        assert!(patterns.kept.borrow().all.len() < MOST);
        let long = "(a|b)".repeat(2_000);
        let refused = eval_row(&matches("a", &long), &[], &env).unwrap_err();
        assert_eq!(refused.state, SqlState::OutOfMemory);
    }

    #[test]
    fn a_query_that_is_asked_to_stop_does() {
        let interrupt = Arc::new(Interrupt::new());
        let patterns = Patterns::new(Some(Arc::clone(&interrupt)));
        let env = Env {
            patterns: Some(&patterns),
            ..Env::default()
        };
        assert_eq!(
            eval_row(&matches("ab", "b$"), &[], &env),
            Ok(Datum::Bool(true))
        );
        interrupt.set(Reason::Timeout);
        let stopped = eval_row(&slow(), &[], &env).unwrap_err();
        assert_eq!(stopped, Reason::Timeout.error());
    }

    #[test]
    fn a_plan_leaves_a_long_search_to_the_query() {
        assert_eq!(slow().fold(&[]), Ok(slow()));
        assert!(matches!(
            matches("ab", "b$").fold(&[]),
            Ok(Expr::Literal { .. })
        ));
        // It asks once a match, each of which reads the whole text.
        let long = matches(&"a".repeat(SHORT + 1), "a*?b|a");
        assert_eq!(long.fold(&[]), Ok(long));
        let short = matches(&"a".repeat(SHORT), "a*?b|a");
        assert!(matches!(short.fold(&[]), Ok(Expr::Literal { .. })));
        // Large patterns, on any text, are few.
        let folding = Folding::default();
        let large = matches("ab", "^((a?){1,120}){1,120}$");
        for _ in 0..200 {
            assert_eq!(large.fold_in(&[], &folding), Ok(large.clone()));
        }
        let next = matches("ab", "b$");
        assert_eq!(next.fold_in(&[], &folding), Ok(next));
        // An ordinary one is small, with classes of all of Unicode too.
        let words = matches("é1 日本", r"^\w+\s[[:alpha:]]{1,5}$");
        assert!(matches!(words.fold(&[]), Ok(Expr::Literal { .. })));
        // What one search asked, another cannot.
        let folding = Folding::default();
        assert_eq!(slow().fold_in(&[], &folding), Ok(slow()));
        let next = matches("ab", "b$");
        assert_eq!(next.fold_in(&[], &folding), Ok(next));
        let e = matches("a", "(").fold(&[]).unwrap_err();
        assert_eq!(e.state, SqlState::InvalidRegularExpression);
    }
}
