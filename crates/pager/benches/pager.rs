//! What the pager adds: to a fault, beside the read of the page; to an announcement of pages that
//! are there; and to a load from one.

#[cfg(target_os = "linux")]
mod linux {
    use criterion::{Criterion, Throughput, criterion_group};
    use pscale_pager::{Fill, Group, PAGE, Pager, Settings, Source, Space};
    use std::hint::black_box;
    use std::sync::Arc;
    use std::time::Duration;

    /// Has every page at hand.
    struct Ready(Vec<u8>);

    impl Source for Ready {
        fn fetch(&self, pages: Vec<Fill>) {
            for fill in pages {
                fill.put(&self.0);
            }
        }

        fn wipe(&self, page: &mut [u8]) {
            page.fill(0);
        }
    }

    fn space(budget: usize, pages: usize) -> (Group, Space) {
        let settings = Settings {
            limit: Duration::from_secs(30),
            retry: Duration::from_secs(1),
            locked: true,
        };
        let group = Pager::get().expect("a pager").group(budget, settings);
        let source = Arc::new(Ready(vec![7; PAGE]));
        let space = group.space(source, pages, []).expect("a space");
        (group, space)
    }

    #[allow(unsafe_code)]
    fn bytes(space: &Space) -> &[u8] {
        // SAFETY: the bytes go to a black box.
        unsafe { space.bytes() }
    }

    fn faults(c: &mut Criterion) {
        let mut group = c.benchmark_group("pager");
        // Each load meets a page that went: the fault, a copy of 64 KiB, and the page that goes.
        let (_full, small) = space(8, 64);
        let mut at = 0;
        group.bench_function("fault_and_evict", |b| {
            b.iter(|| {
                at = (at + 1) % 64;
                black_box(bytes(&small)[at * PAGE])
            });
        });
        // The same pages, announced sixteen at a time: no thread changes.
        let (_full, small) = space(32, 256);
        let mut at = 0;
        group.throughput(Throughput::Elements(16));
        group.bench_function("announce_16_and_evict", |b| {
            b.iter(|| {
                at = (at + 16) % 256;
                small.announce(at..at + 16);
                black_box(bytes(&small)[at * PAGE])
            });
        });
        let (_all, all) = space(64, 64);
        all.announce(0..48);
        let pager = Pager::get().expect("a pager");
        let bytes = &bytes(&all)[PAGE + 5..3 * PAGE];
        group.throughput(Throughput::Elements(1));
        group.bench_function("announce_what_is_there", |b| {
            b.iter(|| pager.announce(black_box(&[bytes])));
        });
        // As the rows that a vector search looks at again: places of one file.
        let places: Vec<_> = (0..64).map(|n| (n * 40_503 % (47 * PAGE), 512)).collect();
        group.throughput(Throughput::Elements(64));
        group.bench_function("announce_64_places_that_are_there", |b| {
            b.iter(|| assert!(pager.announce_in(self::bytes(&all), black_box(&places))));
        });
        // What each search does over an index of ten segments, though all of their pages are there.
        let (pages, _first) = space(64, 1);
        let more: Vec<_> = (0..10)
            .map(|_| {
                pages
                    .space(Arc::new(Ready(vec![7; PAGE])), 1, [])
                    .expect("a space")
            })
            .collect();
        group.throughput(Throughput::Elements(1));
        group.bench_function("watch_ten_spaces", |b| {
            b.iter(|| pages.watch(black_box(&more)).unwrap().check().unwrap());
        });
        group.finish();
    }

    criterion_group!(benches, faults);
}

fn main() {
    #[cfg(target_os = "linux")]
    {
        linux::benches();
        criterion::Criterion::default()
            .configure_from_args()
            .final_summary();
    }
}
