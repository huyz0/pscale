//! Which part of a segment in a pack stays in memory.

mod common;

use common::{Files, TestKeys, borrowed, bytes, plain, read};
use proptest::prelude::*;
use pscale_search::pack::{ALIGN, BLOCK};
use pscale_search::{PackRef, PackWriter};

const NAME: PackRef = PackRef { bucket: 7, id: 99 };

/// Files of which some are read a page at a time, if they are large.
fn large_files() -> impl Strategy<Value = Files> {
    let len = prop_oneof![0..300usize, 0..5 * BLOCK, (2 * BLOCK - 1..=2 * BLOCK + 1)];
    let kind = prop::sample::select(vec!["doc", "tim", "vec", "si", "nvd", "keys"]);
    let file = ("[a-z]{1,4}", kind, any::<u64>(), len);
    let named = |(n, kind, seed, len)| (format!("{n}.{kind}"), bytes(seed, len));
    let of = prop::collection::vec(file.prop_map(named), 1..9);
    of.prop_map(|files| {
        std::collections::BTreeMap::from_iter(files)
            .into_iter()
            .collect()
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    /// What is not whole in the head follows it, and the head has copies of its ends.
    #[test]
    fn a_large_segment_has_a_head(files in large_files(), whole_max in 0..8 * BLOCK as u64) {
        let keys = TestKeys::new();
        let mut w = PackWriter::new(NAME, &keys, Vec::new()).with_whole_max(whole_max);
        let first = w.add(1, &[("a", b"before")]).unwrap();
        let at = w.add(2, &borrowed(&files)).unwrap();
        let sizes = files.iter().map(|f| (&*f.0, f.1.len() as u64));
        prop_assert!(w.len() as u64 - at.region.offset <= PackWriter::estimate(sizes));
        let object = w.finish().unwrap().object;
        prop_assert_eq!(first.region.stored(), at.region.offset);
        prop_assert_eq!(at.region.offset + at.region.stored(), object.len() as u64);
        prop_assert_eq!(&read(&object, 2, &at, &keys).unwrap(), &files);

        let plain = plain(&object, 2, &at, &keys).unwrap();
        let contents = at.region.contents(&plain[..at.region.len as usize]).unwrap();
        let start = at.region.head() * BLOCK;
        let all: usize = files.iter().map(|f| f.1.len()).sum();
        for (name, r) in &contents.files {
            let kind = name.rsplit('.').next().unwrap();
            let paged = all as u64 > whole_max
                && ["doc", "tim", "vec"].contains(&kind)
                && r.len() > 2 * BLOCK;
            prop_assert_eq!(r.start % ALIGN, 0);
            if !paged {
                prop_assert!(r.end <= contents.whole, "{}", name);
                continue;
            }
            prop_assert!(r.start >= start);
            for end in [r.start, r.start + 1_000, r.end - 1_000, r.end - 1] {
                let there = contents.copies.iter().any(|c| c.0 == end / BLOCK);
                prop_assert!(there, "{} at {}", name, end - r.start);
            }
        }
        for (block, r) in &contents.copies {
            let of = &plain[block * BLOCK..plain.len().min((block + 1) * BLOCK)];
            prop_assert!(*block >= at.region.head() && r.start >= contents.whole);
            prop_assert_eq!(of, &plain[r.clone()]);
        }
        prop_assert!(contents.copies.len() <= 4 * files.len());
    }
}
