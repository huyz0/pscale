//! What a space mapped and locked goes with it. A test of its own process: it measures all of it.
#![cfg(target_os = "linux")]

use pscale_pager::{Fill, PAGE, Pager, Settings, Source};
use std::sync::Arc;
use std::time::Duration;

const ROUNDS: usize = 10_000;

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

/// How many pages of ours this process has, by what `/proc/self/status` calls `name`.
fn pages(name: &str) -> usize {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find_map(|l| l.strip_prefix(name));
    let kib = line.unwrap().trim().trim_end_matches(" kB");
    kib.parse::<usize>().unwrap() * 1024 / PAGE
}

#[test]
fn a_space_leaves_nothing_mapped() {
    let settings = Settings {
        limit: Duration::from_secs(30),
        retry: Duration::from_secs(1),
        locked: true,
    };
    let group = Pager::get().unwrap().group(4, settings);
    let mut before = None;
    for _ in 0..=ROUNDS {
        let source = Arc::new(Ready(vec![7; PAGE]));
        let space = group.space(source, 6, []).unwrap();
        for at in 0..6 {
            space.announce(at..at + 1);
        }
        drop(space);
        // The first also starts what the process has once.
        before.get_or_insert_with(|| pages("VmSize:"));
    }
    let evicted = group.usage().evicted;
    assert!(evicted >= 2 * ROUNDS as u64, "{evicted}");
    // One page for each space would be all of them. The heaps that malloc has for each thread take
    // a thousand each.
    let grown = pages("VmSize:").saturating_sub(before.unwrap());
    assert!(grown < ROUNDS / 2, "{grown} pages stay mapped");
    // Nor counted as locked, of which a process may have only so many.
    assert_eq!(pages("VmLck:"), 0);
}
