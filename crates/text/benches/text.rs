//! Texts read by a configuration: the share of `to_tsvector` before it sorts.
//! `PSCALE_TEXT_LOOP=<text>:<n>` reads one of them n times and exits, for an
//! instruction count: `scripts/text-vs-pg.sh` compares that with Postgres's.

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use pscale_text::dictionary::{Configuration, Read, Room};
use pscale_text::parser::{Parser, Unwatched};
use pscale_text::stem::Language;
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};
use std::alloc::System;
use std::hint::black_box;

#[global_allocator]
static ALLOC: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

const TEXTS: [(&str, &str); 2] = [
    ("english", include_str!("english.txt")),
    ("mixed", include_str!("mixed.txt")),
];

fn lexemes(configuration: Configuration, text: &str, room: &mut Room) -> usize {
    let mut bytes = 0;
    let mut reader = configuration.read(text, room, Unwatched);
    while let Ok(Some((_, read))) = reader.read() {
        if let Read::Lexeme(lexeme) = black_box(read) {
            bytes += lexeme.len();
        }
    }
    bytes
}

fn texts(c: &mut Criterion) {
    let english = Configuration::Of(Language::English);
    let room = &mut Room::default();
    if let Ok(spec) = std::env::var("PSCALE_TEXT_LOOP") {
        let (name, n) = spec.split_once(':').unwrap();
        let (_, text) = TEXTS.iter().find(|t| t.0 == name).unwrap();
        for _ in 0..n.parse().unwrap() {
            lexemes(english, text, room);
        }
        return;
    }
    for (name, text) in TEXTS {
        lexemes(english, text, room);
        let region = Region::new(ALLOC);
        lexemes(english, text, room);
        assert_eq!(
            region.change().allocations,
            0,
            "a text that is read allocates nothing"
        );

        let mut group = c.benchmark_group(name);
        group.throughput(Throughput::Bytes(text.len() as u64));
        group.bench_function("tokens", |b| {
            b.iter(|| Parser::new(black_box(text)).count())
        });
        group.bench_function("lexemes", |b| {
            b.iter(|| lexemes(english, black_box(text), room))
        });
        group.finish();
    }
}

criterion_group!(benches, texts);
criterion_main!(benches);
