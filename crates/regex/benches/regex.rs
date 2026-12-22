//! One search of each of 1,000 lines of about 56 bytes, by the shapes
//! patterns have in queries, and of one long text. Postgres's `~` and
//! `regexp_match` over the same lines, less the scan, are the baseline
//! (`scripts/regex-vs-pg.sh`). A pattern that knows its texts allocates
//! nothing for another, which is asserted.

use std::hint::black_box;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use pscale_regex::{Flags, Regex};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static ALLOC: &StatsAlloc<std::alloc::System> = &INSTRUMENTED_SYSTEM;

/// Name, pattern, whether case matters not, and what is asked for: whether
/// it matches, where, or its groups.
const PATTERNS: [(&str, &str, bool, usize); 14] = [
    ("literal", "mail42", false, 0),
    ("class", "[0-9]{4}\\.html", false, 0),
    ("anchored", "^user1[0-9]+@", false, 0),
    ("branches", "mail1|mail2|html 404", false, 0),
    ("end", "5$", false, 0),
    ("icase", "INDEX/9", true, 0),
    ("backref", "(\\d)\\1\\1\\1", false, 0),
    ("ahead", "\\d+(?=\\.html 200 4)", false, 0),
    ("behind", "(?<=index/)9", false, 0),
    ("word", "\\mGET\\M", false, 0),
    ("many_states", "[a-q][^u-z]{13}x", false, 0),
    ("where", "@(\\w+)\\.example", false, 1),
    ("group", "@(\\w+)\\.example", false, 2),
    ("groups", "@(\\w+)\\.example.*/(\\d+)\\.html", false, 3),
];

fn lines() -> Vec<String> {
    let line = |i: u32| {
        format!(
            "user{}@mail{}.example.com GET /index/{}.html 200 {}",
            i * 7919 % 100_000,
            i % 97,
            i * 31 % 1000,
            i * 13 % 5000
        )
    };
    (1..=1000).map(line).collect()
}

fn count(r: &mut Regex, lines: &[String], asked: usize) -> usize {
    let mut spans = [None; 3];
    let found = |l: &&String| {
        let mut s = r.search(black_box(l), &|| false);
        s.find(0, &mut spans[..asked]) == Ok(true)
    };
    lines.iter().filter(found).count()
}

fn bench(c: &mut Criterion) {
    let lines = lines();
    let mut g = c.benchmark_group("regex");
    g.throughput(Throughput::Elements(lines.len() as u64));
    for (name, pattern, icase, asked) in PATTERNS {
        let mut flags = Flags::ADVANCED;
        if icase {
            flags.set(Flags::ICASE);
        }
        let mut r = Regex::new(pattern, flags, &|| false).expect("a pattern");
        let found = count(&mut r, &lines, asked);
        let region = Region::new(ALLOC);
        assert_eq!(count(&mut r, &lines, asked), found);
        let done = region.change();
        assert_eq!(done.allocations + done.reallocations, 0, "{name}");
        g.bench_function(name, |b| b.iter(|| count(&mut r, &lines, asked)));
    }
    // Every match of one text, as `regexp_count` and `regexp_replace` ask.
    let text = lines.concat();
    let mut r = Regex::new("\\d+", Flags::ADVANCED, &|| false).expect("a pattern");
    g.bench_function("all", |b| {
        b.iter(|| {
            let (mut spans, mut from, mut n) = ([None], 0, 0);
            let mut s = r.search(black_box(&text), &|| false);
            while s.find(from, &mut spans) == Ok(true) {
                from = spans[0].map_or(0, |s| s.end);
                n += 1;
            }
            n
        });
    });
    g.finish();
    let mut g = c.benchmark_group("regex_new");
    for (name, pattern, _, _) in PATTERNS {
        g.bench_function(name, |b| {
            b.iter(|| {
                Regex::new(black_box(pattern), Flags::ADVANCED, &|| false).map(|r| r.groups())
            });
        });
    }
    g.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
