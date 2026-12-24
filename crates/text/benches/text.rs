//! `to_tsvector` of texts, and queries of a vector.
//! `PSCALE_TEXT_LOOP=<name>:<n>` does one of them n times and exits, for an
//! instruction count: `scripts/text-vs-pg.sh` compares that with Postgres's.

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use pscale_text::dictionary::{Configuration, Room};
use pscale_text::parser::Unwatched;
use pscale_text::query::{self, Query};
use pscale_text::stem::Language;
use pscale_text::vector::{Vector, build::Builder};
use pscale_text::{rank, search};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};
use std::alloc::System;
use std::hint::black_box;

#[global_allocator]
static ALLOC: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

const TEXTS: [(&str, &str); 2] = [
    ("english", include_str!("english.txt")),
    ("mixed", include_str!("mixed.txt")),
];

/// What people ask of the first text, and what for.
const QUERIES: [(&str, &str, Ask); 5] = [
    ("word", "streets", Ask::Find),
    ("words", WORDS, Ask::Find),
    ("phrase", "narrow <-> brick <-> houses", Ask::Find),
    ("rank", WORDS, Ask::Rank),
    ("covers", WORDS, Ask::RankCovers),
];
const WORDS: &str = "streets & harbour & warehouses";

#[derive(Clone, Copy)]
enum Ask {
    Find,
    Rank,
    RankCovers,
}

const ENGLISH: Configuration = Configuration::Of(Language::English);

fn read(text: &str, builder: &mut Builder, out: &mut Vec<u8>) {
    out.clear();
    let Ok(()) = builder.read(ENGLISH, black_box(text), Unwatched);
    builder.finish(out).unwrap();
}

fn ask(what: Ask, vector: &[u8], query: &[u8]) -> f32 {
    let (vector, query) = black_box((Vector::new(vector), Query::new(query)));
    let Ok(rank) = match what {
        Ask::Find => {
            search::finds(vector, query, Unwatched).map(|found| f32::from(u8::from(found)))
        }
        Ask::Rank => rank::rank(rank::WEIGHTS, vector, query, 0, Unwatched),
        Ask::RankCovers => rank::rank_covers(rank::WEIGHTS, vector, query, 0, Unwatched),
    };
    rank
}

fn asked(text: &str) -> Vec<u8> {
    let mut query = vec![];
    let room = &mut Room::default();
    query::read_with(ENGLISH, text, room, Unwatched, &mut query).unwrap();
    query
}

fn allocations(run: impl FnOnce()) -> usize {
    let region = Region::new(ALLOC);
    run();
    region.change().allocations
}

fn texts(c: &mut Criterion) {
    let (builder, out) = (&mut Builder::default(), &mut vec![]);
    let mut vector = vec![];
    read(TEXTS[0].1, builder, &mut vector);
    if let Ok(spec) = std::env::var("PSCALE_TEXT_LOOP") {
        let (name, n) = spec.split_once(':').unwrap();
        let n: usize = n.parse().unwrap();
        if let Some((_, text)) = TEXTS.iter().find(|t| t.0 == name) {
            (0..n).for_each(|_| read(text, builder, out));
        }
        if let Some((_, query, what)) = QUERIES.iter().find(|q| q.0 == name) {
            let query = asked(query);
            (0..n).for_each(|_| assert!(black_box(ask(*what, &vector, &query)) > 0.0));
        }
        return;
    }
    let mut group = c.benchmark_group("text");
    for (name, text) in TEXTS {
        read(text, builder, out);
        // A text that is read allocates nothing.
        assert_eq!(allocations(|| read(text, builder, out)), 0);
        group.throughput(Throughput::Bytes(text.len() as u64));
        group.bench_function(name, |b| b.iter(|| read(text, builder, out)));
    }
    group.finish();
    let mut group = c.benchmark_group("query");
    for (name, query, what) in QUERIES {
        let query = asked(query);
        // Only what the ranking keeps for a query, however long the text.
        let most = if let Ask::Find = what { 1 } else { 20 };
        let run = || assert!(black_box(ask(what, &vector, &query)) > 0.0);
        let needed = allocations(run);
        assert!(needed <= most, "{name} allocates {needed} times");
        group.bench_function(name, |b| b.iter(|| ask(what, &vector, &query)));
    }
    group.finish();
}

criterion_group!(benches, texts);
criterion_main!(benches);
