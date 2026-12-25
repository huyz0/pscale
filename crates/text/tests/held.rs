//! What is allocated was asked for before, and what is kept is as much as it says. One test, as the
//! allocator counts for the whole process.

use pscale_text::dictionary::Configuration;
use pscale_text::headline::{Headliner, Options};
use pscale_text::parser::{Unwatched, Watch};
use pscale_text::query::{self, Query};
use pscale_text::ranking::{Asked, Found};
use pscale_text::vector::{self, Vector, build::Builder};
use pscale_text::{rank, search};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, Stats, StatsAlloc};
use std::alloc::System;
use std::convert::Infallible;

#[global_allocator]
static MEMORY: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

/// What a call may use without asking.
const FREE: usize = 5 << 10;

#[derive(Default)]
struct Held(usize);

impl Watch for Held {
    type Stop = Infallible;

    fn hold(&mut self, bytes: usize) -> Result<(), Infallible> {
        self.0 += bytes;
        Ok(())
    }

    fn go_on(&mut self) -> Result<(), Infallible> {
        Ok(())
    }
}

fn live(stats: &Stats) -> usize {
    stats.bytes_allocated - stats.bytes_deallocated
}

/// Fails if this allocates more than it asked for. Gives what it left allocated.
fn within(what: &str, run: impl FnOnce(&mut Held)) -> usize {
    within_times(1, what, run)
}

/// The same for one that asks for the most it has at a time: it may give memory back and take it again so
/// many times.
fn within_times(times: usize, what: &str, run: impl FnOnce(&mut Held)) -> usize {
    let mut held = Held::default();
    let region = Region::new(MEMORY);
    run(&mut held);
    let stats = region.change();
    assert!(
        stats.bytes_allocated <= times * (held.0 + FREE),
        "{what}: {} of {}",
        stats.bytes_allocated,
        held.0
    );
    live(&stats)
}

fn vector(text: &str) -> Vec<u8> {
    let mut out = vec![];
    vector::read(text, &mut out).unwrap();
    out
}

fn query(text: &str) -> Vec<u8> {
    let mut out = vec![];
    query::read(text, &mut out).unwrap();
    out
}

/// So many of these with a number each.
fn many(n: usize, of: impl Fn(usize) -> String) -> String {
    (0..n).map(of).collect()
}

fn builders() {
    for words in [1, 40, 5_000, 40_000] {
        // Each word twice, so that places grow by themselves.
        let text = many(words, |n| format!("w{n} ")).repeat(2);
        let mut builder = Builder::default();
        let left = within("a builder", |held| {
            let Ok(()) = builder.read(Configuration::Simple, &text, held);
        });
        let room = left - builder.size();
        assert!(room < FREE, "{words} words: {room}");
        builder.clear();
        assert!(builder.size() <= 4 << 16);
        let mut out = Vec::with_capacity(16 * text.len());
        let Ok(()) = builder.read(Configuration::Simple, &text, Unwatched);
        builder.finish(&mut out).unwrap();
        assert!(builder.size() <= 4 << 16);
        assert_eq!(Vector::new(&out).len(), words);
    }
}

fn headlines() {
    let q = query("w1 & w2:* | w3 <-> w4");
    let options = Options::read("", |_| Err(()), |_| (), Unwatched);
    let options = options.ok().unwrap().unwrap();
    // Of a long query few words, as the query is gone over once a cover.
    let long = many(3_000, |n| format!("v{n} | ")) + "w1 & w2:* | w3 <-> w4";
    let deep = many(3_000, |n| format!("w{} & (", n % 3)) + "w1" + &")".repeat(3_000);
    let [long, deep] = [&long, &deep].map(|q| query(q));
    for (words, q) in [(1, &q), (50, &q), (5_000, &q), (3, &long), (3, &deep)] {
        let text = many(words, |n| format!("w{} ", n % 100));
        let mut headliner = Headliner::default();
        let left = within("a headline", |held| {
            let simple = Configuration::Simple;
            let Ok(()) = headliner.choose(simple, &text, Query::new(q), &options, held);
        });
        let room = left - headliner.kept();
        assert!(room < FREE, "{words} words: {room}");
    }
}

fn found() {
    let q = format!("\"{}\" w1", many(5_000, |n| format!("w{n} ")));
    let mut asked = None;
    within("a question", |held| {
        let Ok(read) = Asked::read(Configuration::Simple, &q, held);
        asked = Some(read);
    });
    let asked = asked.unwrap();
    let text = many(5_000, |n| format!("w{} ", n % 300));
    let mut found = Found::default();
    let left = within("what is found", |held| {
        let of = (Configuration::Simple, &asked);
        let Ok(()) = found.read(of, &text, held);
    });
    let room = left - found.size();
    assert!(room < FREE, "{room}");
}

fn searches() {
    let v = vector(&many(2_000, |n| format!("a{n}:{} ", n + 1)));
    let v = Vector::new(&v);
    let deep = "a:*<0>(".repeat(20) + "a:*" + &")".repeat(20);
    for q in ["a1", "a:* <-> a:*", "a:* <-> !a5", "!a5 <-> !a:*", &deep] {
        let q = query(q);
        within_times(3, "a search", |held| {
            let Ok(_) = search::finds(v, Query::new(&q), held);
        });
        within_times(3, "a rank", |held| {
            let Ok(_) = rank::rank(rank::WEIGHTS, v, Query::new(&q), 0, held);
        });
    }
    // A phrase would be looked for once a cover, each time with memory of its own.
    let q = query("a1 | a:* & a2");
    within_times(3, "a rank of covers", |held| {
        let Ok(_) = rank::rank_covers(rank::WEIGHTS, v, Query::new(&q), 0, held);
    });
}

fn rewrites() {
    let all = query(&(many(3_000, |n| format!("(a & b{n}) | ")) + "c"));
    for (old, new) in [("a", "x & y"), ("b7", ""), ("b", "z")] {
        let [old, new] = [old, new].map(query);
        let [q, old, new] = [&all, &old, &new].map(|q| Query::new(q));
        let mut out = Vec::with_capacity(1 << 20);
        within_times(3, "a query rewritten", |held| {
            query::rewrite(q, old, new, held, &mut out).unwrap();
        });
    }
}

/// Words with many parts, for which the parser goes back.
fn parsers() {
    let parts = "a-".repeat(3_000) + "b";
    let paths = "x@".repeat(3_000) + &"a.b/".repeat(3_000);
    for text in [parts.as_str(), "a/b?c.d-e@f.g:1", &paths] {
        let mut builder = Builder::default();
        within("a parser", |held| {
            let Ok(()) = builder.read(Configuration::Simple, text, held);
        });
    }
}

#[test]
fn all_that_is_allocated_was_asked_for() {
    builders();
    headlines();
    found();
    searches();
    rewrites();
    parsers();
}
