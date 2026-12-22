//! Writing a pack from a segment's files, and opening its blocks.

use criterion::{BatchSize, Criterion, Throughput, criterion_main};
use pscale_search::pack::Opener;
use pscale_search::{PackRef, PackWriter};
use std::hint::black_box;

#[path = "../tests/common/mod.rs"]
mod common;
use common::{TestKeys, borrowed, bytes};

fn packs(c: &mut Criterion) {
    let keys = TestKeys::new();
    // As a segment of 50,000 rows of text and vectors is made up, in small.
    let sizes = [
        25 << 20,
        25 << 20,
        5 << 20,
        2 << 20,
        400 << 10,
        60 << 10,
        900,
        90,
    ];
    let files: Vec<(String, Vec<u8>)> = (0u64..)
        .zip(sizes)
        .map(|(i, n)| (format!("_0_{i}"), bytes(i, n)))
        .collect();
    let files = borrowed(&files);
    let name = PackRef { bucket: 1, id: 1 };
    let total: usize = files.iter().map(|f| f.1.len()).sum();

    let mut g = c.benchmark_group("pack");
    g.sample_size(20);
    g.throughput(Throughput::Bytes(total as u64));
    // The first pack of a node touches its memory for the first time, which can cost more than
    // sealing does; later ones reuse it.
    g.bench_function("write_first", |b| {
        b.iter(|| {
            let mut w = PackWriter::new(name, &keys, Vec::new());
            w.add(1, black_box(&files)).unwrap();
            w.finish()
        });
    });
    let mut buffer = Vec::new();
    g.bench_function("write", |b| {
        b.iter(|| {
            let mut w = PackWriter::new(name, &keys, std::mem::take(&mut buffer));
            w.add(1, black_box(&files)).unwrap();
            buffer = w.finish().unwrap().into_buffer().unwrap();
        });
    });
    let mut w = PackWriter::new(name, &keys, Vec::new());
    let at = w.add(1, &files).unwrap();
    let object = w.finish().unwrap().object;
    let opener = Opener::new(name, 1, at.key_version, &keys).unwrap();
    let mut plain = vec![0u8; at.region.len as usize];
    g.bench_function("open", |b| {
        b.iter_batched_ref(
            || object.to_vec(),
            |raw| {
                for b in at.region.blocks() {
                    let raw = &mut raw[b.offset as usize..][..b.len as usize];
                    let dst = &mut plain[b.at as usize..][..b.plain()];
                    opener.open(&b, raw, dst).unwrap();
                }
            },
            BatchSize::LargeInput,
        );
    });
    g.finish();
}

fn benches() {
    packs(&mut Criterion::default().configure_from_args());
}
criterion_main!(benches);
